//! Introspection: `__schema` and `__type(name:)`, answered from the model (no database), so GraphiQL, codegen and
//! clients' schema loaders work. The introspection types themselves are part of every model.

use crate::exec::{Ctx, GqlError, Out};
use crate::model::{FieldDef, InputDef, Kind, Meta, TypeDef, TypeRef};
use crate::parse::Selection;
use serde_json::{Value, json};

fn field(name: &str, ty: TypeRef) -> FieldDef {
    FieldDef { name: name.into(), description: None, args: vec![], ty, res: crate::model::Res::Plain }
}

fn deprecated_arg() -> InputDef {
    InputDef { name: "includeDeprecated".into(), description: None, ty: TypeRef::named("Boolean"), default: Some((json!(false), "false".into())) }
}

fn object(name: &str, fields: Vec<FieldDef>) -> TypeDef {
    TypeDef {
        name: name.into(),
        kind: Kind::Object,
        description: None,
        fields,
        interfaces: vec![],
        possible: vec![],
        enum_values: vec![],
        inputs: vec![],
        meta: Meta::Plain,
    }
}

fn enumeration(name: &str, values: &[&str]) -> TypeDef {
    TypeDef { kind: Kind::Enum, enum_values: values.iter().map(|v| v.to_string()).collect(), ..object(name, vec![]) }
}

/// The introspection types.
pub fn types() -> Vec<TypeDef> {
    let s = || TypeRef::named("String");
    let b = || TypeRef::named("Boolean");
    let t = || TypeRef::named("__Type");
    let with_dep = |mut f: FieldDef| {
        f.args.push(deprecated_arg());
        f
    };
    vec![
        object(
            "__Schema",
            vec![
                field("description", s()),
                field("types", t().nn().list().nn()),
                field("queryType", t().nn()),
                field("mutationType", t()),
                field("subscriptionType", t()),
                field("directives", TypeRef::named("__Directive").nn().list().nn()),
            ],
        ),
        object(
            "__Type",
            vec![
                field("kind", TypeRef::named("__TypeKind").nn()),
                field("name", s()),
                field("description", s()),
                field("specifiedByURL", s()),
                with_dep(field("fields", TypeRef::named("__Field").nn().list())),
                field("interfaces", t().nn().list()),
                field("possibleTypes", t().nn().list()),
                with_dep(field("enumValues", TypeRef::named("__EnumValue").nn().list())),
                with_dep(field("inputFields", TypeRef::named("__InputValue").nn().list())),
                field("ofType", t()),
                field("isOneOf", b()),
            ],
        ),
        object(
            "__Field",
            vec![
                field("name", s().nn()),
                field("description", s()),
                with_dep(field("args", TypeRef::named("__InputValue").nn().list().nn())),
                field("type", t().nn()),
                field("isDeprecated", b().nn()),
                field("deprecationReason", s()),
            ],
        ),
        object(
            "__InputValue",
            vec![
                field("name", s().nn()),
                field("description", s()),
                field("type", t().nn()),
                field("defaultValue", s()),
                field("isDeprecated", b().nn()),
                field("deprecationReason", s()),
            ],
        ),
        object(
            "__EnumValue",
            vec![field("name", s().nn()), field("description", s()), field("isDeprecated", b().nn()), field("deprecationReason", s())],
        ),
        object(
            "__Directive",
            vec![
                field("name", s().nn()),
                field("description", s()),
                field("locations", TypeRef::named("__DirectiveLocation").nn().list().nn()),
                with_dep(field("args", TypeRef::named("__InputValue").nn().list().nn())),
                field("isRepeatable", b().nn()),
            ],
        ),
        enumeration("__TypeKind", &["SCALAR", "OBJECT", "INTERFACE", "UNION", "ENUM", "INPUT_OBJECT", "LIST", "NON_NULL"]),
        enumeration(
            "__DirectiveLocation",
            &[
                "QUERY", "MUTATION", "SUBSCRIPTION", "FIELD", "FRAGMENT_DEFINITION", "FRAGMENT_SPREAD", "INLINE_FRAGMENT",
                "VARIABLE_DEFINITION", "SCHEMA", "SCALAR", "OBJECT", "FIELD_DEFINITION", "ARGUMENT_DEFINITION", "INTERFACE",
                "UNION", "ENUM", "ENUM_VALUE", "INPUT_OBJECT", "INPUT_FIELD_DEFINITION",
            ],
        ),
    ]
}

struct Directive {
    name: &'static str,
    description: &'static str,
    locations: &'static [&'static str],
    args: Vec<InputDef>,
}

fn directives() -> Vec<Directive> {
    let cond = |d: &str| vec![InputDef { name: "if".into(), description: Some(d.into()), ty: TypeRef::named("Boolean").nn(), default: None }];
    vec![
        Directive {
            name: "include",
            description: "Only include this when the argument is true.",
            locations: &["FIELD", "FRAGMENT_SPREAD", "INLINE_FRAGMENT"],
            args: cond("Included when true."),
        },
        Directive {
            name: "skip",
            description: "Leave this out when the argument is true.",
            locations: &["FIELD", "FRAGMENT_SPREAD", "INLINE_FRAGMENT"],
            args: cond("Skipped when true."),
        },
        Directive {
            name: "deprecated",
            description: "Marks an element as no longer supported.",
            locations: &["FIELD_DEFINITION", "ARGUMENT_DEFINITION", "INPUT_FIELD_DEFINITION", "ENUM_VALUE"],
            args: vec![InputDef {
                name: "reason".into(),
                description: None,
                ty: TypeRef::named("String"),
                default: Some((json!("No longer supported"), "\"No longer supported\"".into())),
            }],
        },
    ]
}

/// A type as introspection sees it: a named one, or a list or non-null wrapper of another.
enum T<'a> {
    Named(&'a TypeDef),
    Wrap(&'static str, &'a TypeRef),
}

fn of<'a>(cx: &'a Ctx, r: &'a TypeRef) -> Result<T<'a>, GqlError> {
    Ok(match r {
        TypeRef::Named(n) => T::Named(cx.model.ty(n).ok_or_else(|| GqlError::new(format!("the schema names a type {n} it lacks")))?),
        TypeRef::List(inner) => T::Wrap("LIST", inner),
        TypeRef::NonNull(inner) => T::Wrap("NON_NULL", inner),
    })
}

fn text(v: Option<&str>) -> Out {
    v.map_or(Out::Null, |s| Out::Raw(Value::String(s.to_string())))
}

fn list<I, F>(items: I, mut f: F) -> Result<Out, GqlError>
where
    I: IntoIterator,
    F: FnMut(I::Item) -> Result<Out, GqlError>,
{
    Ok(Out::List(items.into_iter().map(&mut f).collect::<Result<Vec<_>, _>>()?))
}

/// `__schema { ... }`.
pub fn schema(cx: &Ctx, sel: &[&Selection]) -> Result<Out, GqlError> {
    cx.object("__Schema", sel, |key, name, f| {
        let sub = f.sub();
        Ok(match name {
            "description" => Out::Null,
            "types" => list(cx.model.types.values(), |t| type_out(cx, T::Named(t), &sub))?,
            "queryType" => type_out(cx, T::Named(cx.model.ty("Query").expect("every model has Query")), &sub)?,
            "mutationType" => match cx.model.ty("Mutation") {
                Some(m) if cx.model.mutation => type_out(cx, T::Named(m), &sub)?,
                _ => Out::Null,
            },
            "subscriptionType" => Out::Null,
            "directives" => list(directives(), |d| directive_out(cx, &d, &sub))?,
            _ => return Err(cx.unknown("__Schema", key, f)),
        })
    })
}

/// `__type(name: ...) { ... }`.
pub fn type_named(cx: &Ctx, name: &str, sel: &[&Selection]) -> Result<Out, GqlError> {
    match cx.model.ty(name) {
        Some(t) => type_out(cx, T::Named(t), sel),
        None => Ok(Out::Null),
    }
}

fn include_deprecated(args: &serde_json::Map<String, Value>) -> bool {
    args.get("includeDeprecated").and_then(Value::as_bool).unwrap_or(false)
}

fn type_out(cx: &Ctx, t: T, sel: &[&Selection]) -> Result<Out, GqlError> {
    cx.object("__Type", sel, |key, name, f| {
        let sub = f.sub();
        let named = match &t {
            T::Named(d) => Some(*d),
            T::Wrap(..) => None,
        };
        Ok(match name {
            "kind" => Out::Raw(json!(match &t {
                T::Named(d) => d.kind.name(),
                T::Wrap(k, _) => k,
            })),
            "name" => text(named.map(|d| d.name.as_str())),
            "description" => text(named.and_then(|d| d.description.as_deref())),
            "specifiedByURL" => Out::Null,
            "isOneOf" => match named {
                Some(d) if d.kind == Kind::InputObject => Out::Raw(json!(false)),
                _ => Out::Null,
            },
            "fields" => match named {
                Some(d) if matches!(d.kind, Kind::Object | Kind::Interface) => {
                    cx.args_of("__Type", f)?;
                    list(&d.fields, |fd| field_out(cx, fd, &sub))?
                }
                _ => Out::Null,
            },
            "interfaces" => match named {
                Some(d) if matches!(d.kind, Kind::Object | Kind::Interface) => {
                    list(&d.interfaces, |i| type_out(cx, of(cx, &TypeRef::Named(i.clone()))?, &sub))?
                }
                _ => Out::Null,
            },
            "possibleTypes" => match named {
                Some(d) if d.kind == Kind::Interface => list(&d.possible, |p| type_out(cx, of(cx, &TypeRef::Named(p.clone()))?, &sub))?,
                _ => Out::Null,
            },
            "enumValues" => match named {
                Some(d) if d.kind == Kind::Enum => {
                    let _ = include_deprecated(&cx.args_of("__Type", f)?);
                    list(&d.enum_values, |v| enum_value_out(cx, v, &sub))?
                }
                _ => Out::Null,
            },
            "inputFields" => match named {
                Some(d) if d.kind == Kind::InputObject => list(&d.inputs, |i| input_out(cx, i, &sub))?,
                _ => Out::Null,
            },
            "ofType" => match &t {
                T::Wrap(_, inner) => type_out(cx, of(cx, inner)?, &sub)?,
                T::Named(_) => Out::Null,
            },
            _ => return Err(cx.unknown("__Type", key, f)),
        })
    })
}

fn field_out(cx: &Ctx, fd: &FieldDef, sel: &[&Selection]) -> Result<Out, GqlError> {
    cx.object("__Field", sel, |key, name, f| {
        let sub = f.sub();
        Ok(match name {
            "name" => text(Some(&fd.name)),
            "description" => text(fd.description.as_deref()),
            "args" => list(&fd.args, |a| input_out(cx, a, &sub))?,
            "type" => type_out(cx, of(cx, &fd.ty)?, &sub)?,
            "isDeprecated" => Out::Raw(json!(false)),
            "deprecationReason" => Out::Null,
            _ => return Err(cx.unknown("__Field", key, f)),
        })
    })
}

fn input_out(cx: &Ctx, i: &InputDef, sel: &[&Selection]) -> Result<Out, GqlError> {
    cx.object("__InputValue", sel, |key, name, f| {
        let sub = f.sub();
        Ok(match name {
            "name" => text(Some(&i.name)),
            "description" => text(i.description.as_deref()),
            "type" => type_out(cx, of(cx, &i.ty)?, &sub)?,
            "defaultValue" => text(i.default.as_ref().map(|d| d.1.as_str())),
            "isDeprecated" => Out::Raw(json!(false)),
            "deprecationReason" => Out::Null,
            _ => return Err(cx.unknown("__InputValue", key, f)),
        })
    })
}

fn enum_value_out(cx: &Ctx, v: &str, sel: &[&Selection]) -> Result<Out, GqlError> {
    cx.object("__EnumValue", sel, |key, name, f| {
        Ok(match name {
            "name" => text(Some(v)),
            "description" => Out::Null,
            "isDeprecated" => Out::Raw(json!(false)),
            "deprecationReason" => Out::Null,
            _ => return Err(cx.unknown("__EnumValue", key, f)),
        })
    })
}

fn directive_out(cx: &Ctx, d: &Directive, sel: &[&Selection]) -> Result<Out, GqlError> {
    cx.object("__Directive", sel, |key, name, f| {
        let sub = f.sub();
        Ok(match name {
            "name" => text(Some(d.name)),
            "description" => text(Some(d.description)),
            "locations" => Out::Raw(json!(d.locations)),
            "args" => list(&d.args, |a| input_out(cx, a, &sub))?,
            "isRepeatable" => Out::Raw(json!(false)),
            _ => return Err(cx.unknown("__Directive", key, f)),
        })
    })
}
