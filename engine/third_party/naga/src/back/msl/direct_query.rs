//! Powermove: ray queries that need no query.
//!
//! A query that only ever asks for the nearest (or any) opaque triangle never
//! stops to offer the shader a candidate. Metal answers that with one
//! `intersector::intersect` call, which its compiler makes markedly faster than
//! stepping an `intersection_query` that could have stopped. This finds those
//! queries and writes them that way; `POWERMOVE.md` has the conditions.

use core::fmt::Write;

use super::{
    ray::{INTERSECTION_FUNCTION_NAME, RT_NAMESPACE},
    writer::{StatementContext, TypeContext, WrappedFunction},
    BackendResult, Writer,
};
use crate::{
    back::{self, RayFlag, INDENT},
    valid::FunctionInfo,
    Expression, FastHashSet, Handle, LocalVariable, RayQueryFunction, Statement,
};

const TAGS: &str = "metal::raytracing::instancing, metal::raytracing::triangle_data";

/// The type of the variable that stands for a direct query: its answer.
pub(super) fn result_ty() -> alloc::string::String {
    alloc::format!("{RT_NAMESPACE}::intersection_result<{TAGS}>")
}

/// `object_to_world` and `world_to_object` of `RayIntersection`, which the
/// answer does not carry.
const UNANSWERED: [u32; 2] = [9, 10];

/// The local ray queries of `fun` that can be asked directly.
pub(super) fn find(
    module: &crate::Module,
    fun: &crate::Function,
    info: &FunctionInfo,
) -> FastHashSet<Handle<LocalVariable>> {
    let mut direct: FastHashSet<_> = fun
        .local_variables
        .iter()
        .filter(|(_, local)| {
            matches!(
                module.types[local.ty].inner,
                crate::TypeInner::RayQuery {
                    vertex_return: false
                }
            )
        })
        .map(|(handle, _)| handle)
        .collect();
    if direct.is_empty() {
        return direct;
    }
    check_block(module, fun, info, &fun.body, &mut direct);

    for (get, expr) in fun.expressions.iter() {
        let query = match *expr {
            Expression::RayQueryGetIntersection { query, committed } => {
                // Every use of the answer has to be a field the answer has.
                let fields = fun
                    .expressions
                    .iter()
                    .filter(|&(_, e)| {
                        matches!(*e, Expression::AccessIndex { base, index }
                            if base == get && !UNANSWERED.contains(&index))
                    })
                    .count();
                if committed && fields == info[get].ref_count {
                    continue;
                }
                query
            }
            Expression::RayQueryVertexPositions { query, .. } => query,
            _ => continue,
        };
        reject(fun, query, &mut direct);
    }
    direct
}

fn reject(
    fun: &crate::Function,
    query: Handle<Expression>,
    direct: &mut FastHashSet<Handle<LocalVariable>>,
) {
    if let Expression::LocalVariable(local) = fun.expressions[query] {
        direct.remove(&local);
    }
}

fn check_block(
    module: &crate::Module,
    fun: &crate::Function,
    info: &FunctionInfo,
    block: &crate::Block,
    direct: &mut FastHashSet<Handle<LocalVariable>>,
) {
    for statement in block.iter() {
        match *statement {
            Statement::Block(ref inner) => check_block(module, fun, info, inner, direct),
            Statement::If {
                ref accept,
                ref reject,
                ..
            } => {
                check_block(module, fun, info, accept, direct);
                check_block(module, fun, info, reject, direct);
            }
            Statement::Switch { ref cases, .. } => {
                for case in cases {
                    check_block(module, fun, info, &case.body, direct);
                }
            }
            Statement::Loop {
                ref body,
                ref continuing,
                ..
            } => {
                check_block(module, fun, info, body, direct);
                check_block(module, fun, info, continuing, direct);
            }
            Statement::RayQuery {
                query,
                fun: ref step,
            } => {
                let fits = match *step {
                    RayQueryFunction::Initialize { descriptor, .. } => {
                        only_opaque(module, fun, descriptor)
                    }
                    // Whether there is a candidate must not matter to anyone.
                    RayQueryFunction::Proceed { result } => info[result].ref_count == 0,
                    RayQueryFunction::GenerateIntersection { .. }
                    | RayQueryFunction::ConfirmIntersection
                    | RayQueryFunction::Terminate => false,
                };
                if !fits {
                    reject(fun, query, direct);
                }
            }
            _ => {}
        }
    }
}

/// Whether a ray surely takes every triangle for opaque, and asks for nothing
/// else but perhaps to stop at the first.
fn only_opaque(
    module: &crate::Module,
    fun: &crate::Function,
    descriptor: Handle<Expression>,
) -> bool {
    let Expression::Compose { ref components, .. } = fun.expressions[descriptor] else {
        return false;
    };
    let Some(&flags) = components.first() else {
        return false;
    };
    let (sure, possible) = bits(module, fun, flags);
    let allowed = (RayFlag::OPAQUE | RayFlag::TERMINATE_ON_FIRST_HIT).bits();
    sure & RayFlag::OPAQUE.bits() != 0 && possible & !allowed == 0
}

/// The bits an expression surely has, and those it may have.
fn bits(module: &crate::Module, fun: &crate::Function, expr: Handle<Expression>) -> (u32, u32) {
    const UNKNOWN: (u32, u32) = (0, !0);
    match fun.expressions[expr] {
        Expression::Literal(crate::Literal::U32(value)) => (value, value),
        Expression::Constant(constant) => {
            match module.global_expressions[module.constants[constant].init] {
                Expression::Literal(crate::Literal::U32(value)) => (value, value),
                _ => UNKNOWN,
            }
        }
        Expression::Binary {
            op: crate::BinaryOperator::InclusiveOr,
            left,
            right,
        } => {
            let (a, b) = (bits(module, fun, left), bits(module, fun, right));
            (a.0 | b.0, a.1 | b.1)
        }
        Expression::Select { accept, reject, .. } => {
            let (a, b) = (bits(module, fun, accept), bits(module, fun, reject));
            (a.0 & b.0, a.1 | b.1)
        }
        _ => UNKNOWN,
    }
}

impl<W: Write> Writer<W> {
    /// Writes one step of a direct query. All the work is in the first.
    pub(super) fn write_direct_query_stmt(
        &mut self,
        level: back::Level,
        context: &StatementContext,
        query: Handle<Expression>,
        step: &RayQueryFunction,
    ) -> BackendResult {
        match *step {
            RayQueryFunction::Initialize {
                acceleration_structure,
                descriptor,
            } => {
                let ray_desc = TypeContext {
                    handle: context
                        .expression
                        .module
                        .special_types
                        .ray_desc
                        .expect("ray desc is required as an argument so should be there"),
                    gctx: context.expression.module.to_ctx(),
                    names: &self.names,
                    access: crate::StorageAccess::empty(),
                    first_time: false,
                };
                let inner = level.next();
                writeln!(self.out, "{level}{{")?;
                write!(self.out, "{inner}{ray_desc} desc = ")?;
                self.put_expression(descriptor, &context.expression, false)?;
                writeln!(self.out, ";")?;
                writeln!(self.out, "{inner}{RT_NAMESPACE}::intersector<{TAGS}> nearest;")?;
                writeln!(self.out, "{inner}nearest.assume_geometry_type({RT_NAMESPACE}::geometry_type::triangle);")?;
                writeln!(
                    self.out,
                    "{inner}nearest.force_opacity({RT_NAMESPACE}::forced_opacity::opaque);"
                )?;
                let first = RayFlag::TERMINATE_ON_FIRST_HIT.bits();
                writeln!(
                    self.out,
                    "{inner}nearest.accept_any_intersection((desc.flags & {first}) != 0);"
                )?;
                write!(self.out, "{inner}")?;
                self.put_expression(query, &context.expression, true)?;
                write!(self.out, " = nearest.intersect({RT_NAMESPACE}::ray(desc.origin, desc.dir, desc.tmin, desc.tmax), ")?;
                self.put_expression(acceleration_structure, &context.expression, true)?;
                writeln!(self.out, ", desc.cull_mask);")?;
                writeln!(self.out, "{level}}}")?;
                Ok(())
            }
            // Nothing asks what this returned.
            RayQueryFunction::Proceed { .. } => Ok(()),
            _ => unreachable!("a direct query takes no candidates"),
        }
    }

    /// Writes the function that reads a direct query's answer.
    pub(super) fn write_direct_query_get(&mut self, module: &crate::Module) -> BackendResult {
        if !self
            .wrapped_functions
            .insert(WrappedFunction::DirectQueryGetIntersection)
        {
            return Ok(());
        }
        let intersection = TypeContext {
            handle: module
                .special_types
                .ray_intersection
                .expect("intersection ty should be there for intersection function"),
            gctx: module.to_ctx(),
            names: &self.names,
            access: crate::StorageAccess::empty(),
            first_time: false,
        };
        let kind = crate::RayQueryIntersection::Triangle as u32;
        writeln!(
            self.out,
            "{intersection} {INTERSECTION_FUNCTION_NAME}_true({} found) {{
{INDENT}{intersection} intersection = {intersection} {{}};
{INDENT}if (found.type == {RT_NAMESPACE}::intersection_type::triangle) {{
{INDENT}{INDENT}intersection.kind = {kind};
{INDENT}{INDENT}intersection.t = found.distance;
{INDENT}{INDENT}intersection.instance_custom_data = found.user_instance_id;
{INDENT}{INDENT}intersection.instance_index = found.instance_id;
{INDENT}{INDENT}intersection.geometry_index = found.geometry_id;
{INDENT}{INDENT}intersection.primitive_index = found.primitive_id;
{INDENT}{INDENT}intersection.barycentrics = found.triangle_barycentric_coord;
{INDENT}{INDENT}intersection.front_face = found.triangle_front_facing;
{INDENT}}}
{INDENT}return intersection;
}}",
            result_ty()
        )?;
        Ok(())
    }
}
