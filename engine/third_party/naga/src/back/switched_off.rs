//! Powermove: leaves out what a pipeline's constants switch off.
//!
//! Studio's tracer is one shader with a switch for each thing a scene can hold,
//! asked through small functions (`cap_on(CAP_GLASS)`). Metal's compiler drops
//! the switched-off parts at once. NVIDIA's works through the whole program
//! first, for a minute and more. So this takes the branches the constants
//! choose, puts the answers of the small functions in place of their calls, and
//! drops what nobody calls any more. What is left computes what it did.
//!
//! Only whole numbers and truth values are followed, never a float: nothing is
//! computed here that a card would have rounded.

// Upstream's naga does without it; the switch below needs it.
extern crate std;

use alloc::{vec, vec::Vec};
use core::mem;

use crate::{
    BinaryOperator, Block, Expression, FastHashMap, Function, Handle, Literal, LocalVariable,
    Module, Statement, SwitchCase, UnaryOperator,
};

/// The module without what its literals switch off. Its expressions have
/// changed: it must be validated again. `PM_KEEP_SWITCHED_OFF=1` leaves the
/// module whole, to compare the two.
pub(super) fn leave_out(module: &mut Module) {
    if std::env::var_os("PM_KEEP_SWITCHED_OFF").is_some_and(|v| v == "1") {
        return;
    }
    // What falls away in one round can settle a test in the next.
    for _ in 0..2 {
        let functions: Vec<_> = module.functions.iter().map(|(h, _)| h).collect();
        for handle in functions {
            let new = Walk::whole(module, &module.functions[handle]);
            new.put(&mut module.functions[handle]);
        }
        for i in 0..module.entry_points.len() {
            let new = Walk::whole(module, &module.entry_points[i].function);
            new.put(&mut module.entry_points[i].function);
        }
        crate::compact::compact(module, crate::compact::KeepUnused::No);
    }
}

struct Shorter {
    body: Block,
    /// Calls whose answer is known: they are gone.
    answers: FastHashMap<Handle<Expression>, Literal>,
}

impl Shorter {
    fn put(self, function: &mut Function) {
        function.body = self.body;
        // A name keeps its expression, and with it what a dropped branch called.
        function.named_expressions.clear();
        for (expression, literal) in self.answers {
            function.expressions[expression] = Expression::Literal(literal);
        }
    }
}

/// Goes through a function in the order it runs, with the values it knows.
struct Walk<'a> {
    module: &'a Module,
    function: &'a Function,
    arguments: Vec<Option<Literal>>,
    known: FastHashMap<Handle<Expression>, Literal>,
    locals: FastHashMap<Handle<LocalVariable>, Literal>,
    answers: FastHashMap<Handle<Expression>, Literal>,
    /// What each `return` that can be reached gives, if it is known.
    returns: Vec<Option<Literal>>,
}

impl<'a> Walk<'a> {
    fn new(module: &'a Module, function: &'a Function, arguments: Vec<Option<Literal>>) -> Self {
        let mut walk = Walk {
            module,
            function,
            arguments,
            known: FastHashMap::default(),
            locals: FastHashMap::default(),
            answers: FastHashMap::default(),
            returns: Vec::new(),
        };
        for (handle, variable) in function.local_variables.iter() {
            if let Some(literal) = variable.init.and_then(|init| walk.value(init)) {
                walk.locals.insert(handle, literal);
            }
        }
        walk
    }

    fn whole(module: &'a Module, function: &'a Function) -> Shorter {
        let mut walk = Walk::new(module, function, vec![None; function.arguments.len()]);
        let (body, _) = walk.block(&function.body);
        Shorter {
            body,
            answers: walk.answers,
        }
    }

    fn value(&self, expression: Handle<Expression>) -> Option<Literal> {
        let literal = match self.function.expressions[expression] {
            Expression::Literal(literal) => Some(literal),
            Expression::Constant(constant) => {
                match self.module.global_expressions[self.module.constants[constant].init] {
                    Expression::Literal(literal) => Some(literal),
                    _ => None,
                }
            }
            Expression::FunctionArgument(i) => self.arguments[i as usize],
            _ => self.known.get(&expression).copied(),
        };
        literal.filter(|literal| {
            matches!(
                *literal,
                Literal::Bool(_) | Literal::U32(_) | Literal::I32(_)
            )
        })
    }

    fn emit(&mut self, expression: Handle<Expression>) {
        let value = match self.function.expressions[expression] {
            Expression::Load { pointer } => match self.function.expressions[pointer] {
                Expression::LocalVariable(local) => self.locals.get(&local).copied(),
                _ => None,
            },
            Expression::Unary {
                op: UnaryOperator::LogicalNot,
                expr,
            } => match self.value(expr) {
                Some(Literal::Bool(held)) => Some(Literal::Bool(!held)),
                _ => None,
            },
            Expression::Select {
                condition,
                accept,
                reject,
            } => match self.value(condition) {
                Some(Literal::Bool(held)) => self.value(if held { accept } else { reject }),
                _ => None,
            },
            Expression::Binary { op, left, right } => {
                binary(op, self.value(left), self.value(right))
            }
            _ => None,
        };
        match value {
            Some(value) => self.known.insert(expression, value),
            None => self.known.remove(&expression),
        };
    }

    /// The variable a pointer leads into.
    fn variable(&self, mut pointer: Handle<Expression>) -> Option<Handle<LocalVariable>> {
        loop {
            match self.function.expressions[pointer] {
                Expression::LocalVariable(local) => return Some(local),
                Expression::Access { base, .. } | Expression::AccessIndex { base, .. } => {
                    pointer = base
                }
                _ => return None,
            }
        }
    }

    fn forget(&mut self, pointer: Handle<Expression>) {
        if let Some(local) = self.variable(pointer) {
            self.locals.remove(&local);
        }
    }

    /// Forgets the variables a block may write.
    fn forget_written(&mut self, block: &Block) {
        for statement in block.iter() {
            match *statement {
                Statement::Block(ref block) => self.forget_written(block),
                Statement::If {
                    ref accept,
                    ref reject,
                    ..
                } => {
                    self.forget_written(accept);
                    self.forget_written(reject);
                }
                Statement::Switch { ref cases, .. } => {
                    for case in cases {
                        self.forget_written(&case.body);
                    }
                }
                Statement::Loop {
                    ref body,
                    ref continuing,
                    ..
                } => {
                    self.forget_written(body);
                    self.forget_written(continuing);
                }
                Statement::Store { pointer, .. } => self.forget(pointer),
                Statement::Call { ref arguments, .. } => {
                    for argument in arguments {
                        self.forget(*argument);
                    }
                }
                _ => {}
            }
        }
    }

    /// What is left of a block, and whether it never comes to its end.
    fn block(&mut self, block: &Block) -> (Block, bool) {
        let mut out = Block::new();
        for (statement, span) in block.span_iter() {
            match *statement {
                Statement::Emit(ref range) => {
                    for expression in range.clone() {
                        self.emit(expression);
                    }
                }
                Statement::Block(ref inner) => {
                    let (inner, left) = self.block(inner);
                    out.push(Statement::Block(inner), *span);
                    if left {
                        return (out, true);
                    }
                    continue;
                }
                Statement::If {
                    condition,
                    ref accept,
                    ref reject,
                } => {
                    if let Some(Literal::Bool(held)) = self.value(condition) {
                        let (inner, left) = self.block(if held { accept } else { reject });
                        out.push(Statement::Block(inner), *span);
                        if left {
                            return (out, true);
                        }
                        continue;
                    }
                    let before = self.locals.clone();
                    let (accept, accept_left) = self.block(accept);
                    let accepted = mem::replace(&mut self.locals, before);
                    let (reject, reject_left) = self.block(reject);
                    if reject_left {
                        self.locals = accepted;
                    } else if !accept_left {
                        self.locals.retain(|k, v| accepted.get(k) == Some(v));
                    }
                    out.push(
                        Statement::If {
                            condition,
                            accept,
                            reject,
                        },
                        *span,
                    );
                    if accept_left && reject_left {
                        return (out, true);
                    }
                    continue;
                }
                Statement::Switch {
                    selector,
                    ref cases,
                } => {
                    for case in cases {
                        self.forget_written(&case.body);
                    }
                    let before = self.locals.clone();
                    let cases = cases
                        .iter()
                        .map(|case| {
                            self.locals = before.clone();
                            SwitchCase {
                                body: self.block(&case.body).0,
                                ..case.clone()
                            }
                        })
                        .collect();
                    self.locals = before;
                    out.push(Statement::Switch { selector, cases }, *span);
                    continue;
                }
                Statement::Loop {
                    ref body,
                    ref continuing,
                    break_if,
                } => {
                    self.forget_written(body);
                    self.forget_written(continuing);
                    let before = self.locals.clone();
                    let (body, _) = self.block(body);
                    self.locals = before.clone();
                    let (continuing, _) = self.block(continuing);
                    self.locals = before;
                    out.push(
                        Statement::Loop {
                            body,
                            continuing,
                            break_if,
                        },
                        *span,
                    );
                    continue;
                }
                Statement::Store { pointer, value } => {
                    match (self.value(value), &self.function.expressions[pointer]) {
                        (Some(value), &Expression::LocalVariable(local)) => {
                            self.locals.insert(local, value);
                        }
                        _ => self.forget(pointer),
                    }
                }
                Statement::Call {
                    function,
                    ref arguments,
                    result,
                } => {
                    if let Some(result) = result {
                        if let Some(answer) = self.answer(function, arguments) {
                            self.known.insert(result, answer);
                            self.answers.insert(result, answer);
                            continue;
                        }
                    }
                    for argument in arguments {
                        self.forget(*argument);
                    }
                }
                Statement::Return { value } => {
                    self.returns.push(value.and_then(|v| self.value(v)));
                    out.push(statement.clone(), *span);
                    return (out, true);
                }
                Statement::Break | Statement::Continue | Statement::Kill => {
                    out.push(statement.clone(), *span);
                    return (out, true);
                }
                _ => {}
            }
            out.push(statement.clone(), *span);
        }
        (out, false)
    }

    /// What a call gives, if it does nothing but give one known value.
    fn answer(
        &self,
        function: Handle<Function>,
        arguments: &[Handle<Expression>],
    ) -> Option<Literal> {
        let callee = &self.module.functions[function];
        if !only_answers(self.module, callee, &callee.body) {
            return None;
        }
        let arguments = arguments.iter().map(|a| self.value(*a)).collect();
        let mut walk = Walk::new(self.module, callee, arguments);
        walk.block(&callee.body);
        let first = *walk.returns.first()?;
        first.filter(|_| walk.returns.iter().all(|other| *other == first))
    }
}

/// Whether a function writes nothing but its own variables, and always ends.
fn only_answers(module: &Module, function: &Function, block: &Block) -> bool {
    block.iter().all(|statement| match *statement {
        Statement::Emit(_) | Statement::Return { .. } | Statement::Break => true,
        Statement::Block(ref block) => only_answers(module, function, block),
        Statement::If {
            ref accept,
            ref reject,
            ..
        } => only_answers(module, function, accept) && only_answers(module, function, reject),
        Statement::Store { pointer, .. } => {
            matches!(function.expressions[pointer], Expression::LocalVariable(_))
        }
        Statement::Call { function, .. } => {
            let callee = &module.functions[function];
            only_answers(module, callee, &callee.body)
        }
        _ => false,
    })
}

fn binary(op: BinaryOperator, left: Option<Literal>, right: Option<Literal>) -> Option<Literal> {
    use BinaryOperator as Op;
    use Literal::{Bool, U32};
    // One side can settle it.
    for side in [left, right] {
        match (op, side) {
            (Op::LogicalAnd | Op::And, Some(Bool(false))) => return Some(Bool(false)),
            (Op::LogicalOr | Op::InclusiveOr, Some(Bool(true))) => return Some(Bool(true)),
            (Op::And, Some(U32(0))) => return Some(U32(0)),
            _ => {}
        }
    }
    let (left, right) = (left?, right?);
    Some(match (op, left, right) {
        (Op::Equal, ..) => Bool(left == right),
        (Op::NotEqual, ..) => Bool(left != right),
        (Op::LogicalAnd | Op::And, Bool(a), Bool(b)) => Bool(a && b),
        (Op::LogicalOr | Op::InclusiveOr, Bool(a), Bool(b)) => Bool(a || b),
        (Op::And, U32(a), U32(b)) => U32(a & b),
        (Op::InclusiveOr, U32(a), U32(b)) => U32(a | b),
        (Op::ExclusiveOr, U32(a), U32(b)) => U32(a ^ b),
        (Op::Less, U32(a), U32(b)) => Bool(a < b),
        (Op::LessEqual, U32(a), U32(b)) => Bool(a <= b),
        (Op::Greater, U32(a), U32(b)) => Bool(a > b),
        (Op::GreaterEqual, U32(a), U32(b)) => Bool(a >= b),
        _ => return None,
    })
}
