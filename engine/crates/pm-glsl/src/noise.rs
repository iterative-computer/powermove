//! Noise that every graphics card answers differently, and what a program
//! does with it.
//!
//! `fract(sin(x) * 43758.5)` takes the last bits of a sine and makes them the
//! first: two cards whose sines differ by nothing anyone sees give two
//! unrelated numbers. As grain that is no matter. Where it decides *which
//! place* of a picture is read, one machine bends the picture another way than
//! the next; a table in the program is a picture too (the letters of an ASCII
//! effect). [`of`] follows the values through a translated program and tells
//! the two apart, whatever the author called them.

use std::collections::HashMap;

use naga::{
    BinaryOperator, Block, Expression, Function, GlobalVariable, Handle, Literal, LocalVariable,
    MathFunction, Module, SampleLevel, Statement,
};

/// What a program does with such noise.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Noise {
    /// It decides a place a picture, or a table, is read at.
    pub bends: bool,
    /// It is in what the program draws.
    pub draws: bool,
    /// The program reads a picture at a place another picture gives: noise
    /// drawn by the pass before would bend this one.
    pub follows: bool,
}

impl Noise {
    /// A program that can't be looked at.
    pub const UNKNOWN: Noise = Noise {
        bends: true,
        draws: true,
        follows: true,
    };
}

/// A sine times at least this much, cut to its fraction, is noise. Waves that
/// only wrap around stay far below it, and every hash far above.
const BIG: f32 = 64.;

/// What is known of a value.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Value {
    noise: bool,
    /// It comes from a picture.
    read: bool,
    /// It has a sine in it, times this. 0: none.
    wave: f32,
    /// The number it is, at most, when the program says.
    known: Option<f32>,
}

impl Value {
    fn and(self, other: Value) -> Value {
        Value {
            noise: self.noise || other.noise,
            read: self.read || other.read,
            wave: self.wave.max(other.wave),
            known: None,
        }
    }

    /// One of the two, whichever way the program went.
    fn or(self, other: Value) -> Value {
        Value {
            known: self.known.filter(|_| self.known == other.known),
            ..self.and(other)
        }
    }

    fn times(self, other: Value) -> Value {
        // How large a factor is that the program doesn't say, nobody knows.
        let by = |wave: f32, factor: Value| match factor.known {
            _ if wave == 0. => 0.,
            Some(n) => (wave * n).min(f32::MAX),
            None => f32::MAX,
        };
        Value {
            wave: by(self.wave, other).max(by(other.wave, self)),
            known: self.known.zip(other.known).map(|(a, b)| a * b),
            ..self.and(other)
        }
    }

    /// Cut to its fraction, or to whole numbers.
    fn cut(self) -> Value {
        Value {
            noise: self.noise || self.wave >= BIG,
            wave: 0.,
            known: None,
            ..self
        }
    }
}

/// Where a pointer leads.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Place {
    Global(Handle<GlobalVariable>),
    Local(Handle<LocalVariable>),
    Argument(u32),
}

/// What the variables hold at one point of a function.
type Memory = HashMap<Place, Value>;

struct Walk<'m> {
    module: &'m Module,
    found: Noise,
    /// How many more statements are followed. A program can be written to
    /// take forever; one that isn't through by then counts as bending.
    left: u32,
}

/// One call of a function.
struct Call<'m> {
    function: &'m Function,
    values: HashMap<Handle<Expression>, Value>,
    memory: Memory,
    /// What decided that this statement runs.
    why: Value,
    /// What decided that a loop went on.
    escape: Value,
    result: Value,
}

/// What the fragment program in `module` does with noise.
pub fn of(module: &Module) -> Noise {
    let mut walk = Walk {
        module,
        found: Noise::default(),
        left: 5_000_000,
    };
    for entry in &module.entry_points {
        let arguments = vec![Value::default(); entry.function.arguments.len()];
        let (result, _) = walk.call(&entry.function, arguments, Memory::new());
        walk.found.draws |= result.noise;
    }
    walk.found
}

impl<'m> Walk<'m> {
    /// Its result, and what the arguments it was given pointers to and the
    /// globals hold after it.
    fn call(
        &mut self,
        function: &'m Function,
        arguments: Vec<Value>,
        globals: Memory,
    ) -> (Value, Memory) {
        let mut memory = globals;
        for (i, value) in arguments.iter().enumerate() {
            memory.insert(Place::Argument(i as u32), *value);
        }
        let mut call = Call {
            function,
            values: HashMap::new(),
            memory,
            why: Value::default(),
            escape: Value::default(),
            result: Value::default(),
        };
        for (local, variable) in function.local_variables.iter() {
            let start = variable.init.map(|init| self.value(&mut call, init));
            call.memory.insert(Place::Local(local), start.unwrap_or_default());
        }
        self.block(&mut call, &function.body);
        call.memory.retain(|place, _| !matches!(place, Place::Local(_)));
        (call.result, call.memory)
    }

    fn block(&mut self, call: &mut Call<'m>, block: &'m Block) {
        for statement in block {
            if self.left == 0 {
                self.found.bends = true;
                return;
            }
            self.left -= 1;
            self.statement(call, statement);
        }
    }

    /// Runs `block` for `reason`, from what the variables hold now.
    fn branch(&mut self, call: &mut Call<'m>, block: &'m Block, reason: Value) -> Memory {
        let (before, why) = (call.memory.clone(), call.why);
        call.why = why.and(reason);
        self.block(call, block);
        call.why = why;
        std::mem::replace(&mut call.memory, before)
    }

    fn statement(&mut self, call: &mut Call<'m>, statement: &'m Statement) {
        match statement {
            Statement::Emit(range) => {
                for handle in range.clone() {
                    call.values.remove(&handle);
                    self.value(call, handle);
                }
            }
            Statement::Block(block) => self.block(call, block),
            Statement::If {
                condition,
                accept,
                reject,
            } => {
                let condition = self.value(call, *condition);
                let accepted = self.branch(call, accept, condition);
                call.memory = self.branch(call, reject, condition);
                join(&mut call.memory, accepted);
            }
            Statement::Switch { selector, cases } => {
                let selector = self.value(call, *selector);
                let before = call.memory.clone();
                for case in cases {
                    // A case may fall through from the one before.
                    let after = self.branch(call, &case.body, selector);
                    join(&mut call.memory, after);
                }
                join(&mut call.memory, before);
            }
            Statement::Loop {
                body,
                continuing,
                break_if,
            } => {
                let outside = std::mem::take(&mut call.escape);
                // Each round can only learn more, and there is little to learn.
                for _ in 0..64 {
                    let before = call.memory.clone();
                    let after = self.branch(call, body, call.escape);
                    join(&mut call.memory, after);
                    let after = self.branch(call, continuing, call.escape);
                    join(&mut call.memory, after);
                    if let Some(end) = break_if {
                        let end = self.value(call, *end);
                        call.escape = call.escape.and(end);
                    }
                    if call.memory == before {
                        break;
                    }
                }
                call.escape = outside;
            }
            Statement::Break | Statement::Continue => {
                call.escape = call.escape.and(call.why);
            }
            Statement::Return { value } => {
                let value = value.map(|v| self.value(call, v)).unwrap_or_default();
                call.result = call.result.and(value).and(call.why);
            }
            Statement::Store { pointer, value } => {
                let value = self.value(call, *value);
                let index = self.index(call, *pointer);
                let stored = Value {
                    known: value.known,
                    ..value.and(index).and(call.why)
                };
                store(call, *pointer, stored);
            }
            Statement::Call {
                function,
                arguments,
                result,
            } => {
                let target = &self.module.functions[*function];
                let given = arguments.iter();
                let given = given.map(|a| self.given(call, *a)).collect::<Vec<_>>();
                let globals = call.memory.iter();
                let globals = globals.filter(|(place, _)| matches!(place, Place::Global(_)));
                let globals = globals.map(|(place, value)| (*place, *value)).collect();
                let (value, after) = self.call(target, given, globals);
                for (place, value) in after {
                    let value = Value {
                        known: value.known,
                        ..value.and(call.why)
                    };
                    match place {
                        Place::Argument(i) if whole(call.function, arguments[i as usize]).is_some() => {
                            store(call, arguments[i as usize], value);
                        }
                        Place::Global(_) => {
                            call.memory.insert(place, value);
                        }
                        _ => {}
                    }
                }
                if let Some(result) = result {
                    call.values.insert(*result, value);
                }
            }
            // A fragment program has no others that hold a value.
            _ => {}
        }
    }

    /// What is passed for `argument`: a pointer passes what it leads to.
    fn given(&mut self, call: &mut Call<'m>, argument: Handle<Expression>) -> Value {
        match whole(call.function, argument) {
            Some((place, _)) => self.held(call, place),
            None => self.value(call, argument),
        }
    }

    fn held(&mut self, call: &mut Call<'m>, place: Place) -> Value {
        if let Some(value) = call.memory.get(&place) {
            return *value;
        }
        match place {
            Place::Global(global) => {
                let init = self.module.global_variables[global].init;
                init.map(|init| self.constant(init)).unwrap_or_default()
            }
            _ => Value::default(),
        }
    }

    fn constant(&self, handle: Handle<Expression>) -> Value {
        let known = |known| Value {
            known,
            ..Value::default()
        };
        match &self.module.global_expressions[handle] {
            Expression::Literal(literal) => known(number(literal)),
            Expression::Constant(constant) => self.constant(self.module.constants[*constant].init),
            Expression::ZeroValue(_) => known(Some(0.)),
            Expression::Splat { value, .. } => self.constant(*value),
            Expression::Compose { components, .. } => {
                known(largest(components.iter().map(|c| self.constant(*c))))
            }
            _ => Value::default(),
        }
    }

    fn value(&mut self, call: &mut Call<'m>, handle: Handle<Expression>) -> Value {
        if let Some(value) = call.values.get(&handle) {
            return *value;
        }
        let known = |known| Value {
            known,
            ..Value::default()
        };
        let value = match &call.function.expressions[handle] {
            Expression::Literal(literal) => known(number(literal)),
            Expression::Constant(c) => self.constant(self.module.constants[*c].init),
            Expression::ZeroValue(_) => known(Some(0.)),
            Expression::Splat { value, .. } => self.value(call, *value),
            Expression::Swizzle { vector, .. } => self.value(call, *vector),
            Expression::Compose { components, .. } => {
                let parts: Vec<_> = components.iter().map(|c| self.value(call, *c)).collect();
                let all = parts.iter().fold(Value::default(), |a, b| a.and(*b));
                Value {
                    known: largest(parts.into_iter()),
                    ..all
                }
            }
            Expression::Access { base, index } => {
                let index = self.value(call, *index);
                self.place(index);
                self.value(call, *base).and(index)
            }
            Expression::AccessIndex { base, .. } => self.value(call, *base),
            Expression::FunctionArgument(i) => self.held(call, Place::Argument(*i)),
            Expression::Load { pointer } => match whole(call.function, *pointer) {
                Some((place, _)) => {
                    let index = self.index(call, *pointer);
                    self.place(index);
                    let held = self.held(call, place);
                    Value {
                        known: held.known,
                        ..held.and(index)
                    }
                }
                None => Value::default(),
            },
            Expression::ImageSample {
                coordinate,
                offset,
                level,
                array_index,
                ..
            } => {
                let mut places = vec![*coordinate];
                places.extend(offset.iter().chain(array_index));
                match level {
                    SampleLevel::Auto | SampleLevel::Zero => {}
                    SampleLevel::Exact(level) | SampleLevel::Bias(level) => places.push(*level),
                    SampleLevel::Gradient { x, y } => places.extend([*x, *y]),
                }
                self.sample(call, &places)
            }
            Expression::ImageLoad {
                coordinate, level, ..
            } => {
                let mut places = vec![*coordinate];
                places.extend(level);
                self.sample(call, &places)
            }
            Expression::Unary { expr, .. } => self.value(call, *expr),
            Expression::Binary { op, left, right } => {
                let (left, right) = (self.value(call, *left), self.value(call, *right));
                match op {
                    BinaryOperator::Multiply => left.times(right),
                    BinaryOperator::Divide => left.times(Value {
                        known: right.known.map(|n| 1. / n),
                        ..right
                    }),
                    BinaryOperator::Modulo => left.and(right).cut(),
                    _ => left.and(right),
                }
            }
            Expression::Select {
                condition,
                accept,
                reject,
            } => {
                let condition = self.value(call, *condition);
                let (accept, reject) = (self.value(call, *accept), self.value(call, *reject));
                accept.or(reject).and(condition)
            }
            Expression::Derivative { expr, .. } => self.value(call, *expr),
            Expression::Relational { argument, .. } => self.value(call, *argument),
            Expression::As { expr, kind, .. } => {
                let value = self.value(call, *expr);
                if *kind == naga::ScalarKind::Float { value } else { value.cut() }
            }
            Expression::Math {
                fun,
                arg,
                arg1,
                arg2,
                arg3,
            } => {
                let first = self.value(call, *arg);
                let rest = [arg1, arg2, arg3].map(|a| a.map(|a| self.value(call, a)));
                let all = rest.iter().flatten().fold(first, |a, b| a.and(*b));
                match fun {
                    MathFunction::Sin | MathFunction::Cos | MathFunction::Tan => Value {
                        wave: 1.,
                        known: None,
                        ..first
                    },
                    MathFunction::Fract
                    | MathFunction::Floor
                    | MathFunction::Ceil
                    | MathFunction::Round
                    | MathFunction::Trunc => first.cut(),
                    MathFunction::Dot => first.times(rest[0].unwrap_or_default()),
                    MathFunction::Fma => first
                        .times(rest[0].unwrap_or_default())
                        .and(rest[1].unwrap_or_default()),
                    MathFunction::Abs => first,
                    _ => all,
                }
            }
            _ => Value::default(),
        };
        call.values.insert(handle, value);
        value
    }

    /// What decides which part of its variable `pointer` leads to.
    fn index(&mut self, call: &mut Call<'m>, pointer: Handle<Expression>) -> Value {
        match call.function.expressions[pointer] {
            Expression::Access { base, index } => {
                let index = self.value(call, index);
                index.and(self.index(call, base))
            }
            Expression::AccessIndex { base, .. } => self.index(call, base),
            _ => Value::default(),
        }
    }

    /// Something is read at a place this decides.
    fn place(&mut self, place: Value) {
        self.found.bends |= place.noise;
        self.found.follows |= place.read;
    }

    fn sample(&mut self, call: &mut Call<'m>, places: &[Handle<Expression>]) -> Value {
        let places = places.iter().map(|p| self.value(call, *p));
        let place = places.fold(Value::default(), Value::and);
        self.place(place);
        Value {
            noise: place.noise,
            read: true,
            ..Value::default()
        }
    }
}

fn number(literal: &Literal) -> Option<f32> {
    match *literal {
        Literal::F64(n) => Some(n as f32),
        Literal::F32(n) => Some(n),
        Literal::U32(n) => Some(n as f32),
        Literal::I32(n) => Some(n as f32),
        _ => None,
    }
    .map(f32::abs)
}

/// The largest of numbers that are all known.
fn largest(values: impl Iterator<Item = Value>) -> Option<f32> {
    values.map(|v| v.known).try_fold(0f32, |most, n| Some(most.max(n?)))
}

/// The variable a pointer leads into, and whether to all of it.
fn whole(function: &Function, pointer: Handle<Expression>) -> Option<(Place, bool)> {
    match &function.expressions[pointer] {
        Expression::GlobalVariable(global) => Some((Place::Global(*global), true)),
        Expression::LocalVariable(local) => Some((Place::Local(*local), true)),
        Expression::FunctionArgument(i) => Some((Place::Argument(*i), true)),
        Expression::Access { base, .. } | Expression::AccessIndex { base, .. } => {
            whole(function, *base).map(|(place, _)| (place, false))
        }
        _ => None,
    }
}

fn store(call: &mut Call<'_>, pointer: Handle<Expression>, value: Value) {
    let Some((place, all)) = whole(call.function, pointer) else {
        return;
    };
    let before = call.memory.get(&place).copied().filter(|_| !all);
    let after = before.map_or(value, |before| before.or(value));
    call.memory.insert(place, after);
}

fn join(memory: &mut Memory, other: Memory) {
    for (place, value) in other {
        let held = memory.entry(place).or_insert(value);
        *held = held.or(value);
    }
}
