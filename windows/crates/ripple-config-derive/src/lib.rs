//! The derive macros behind ripple's settings and commands: `ConfigSchema` for settings structs,
//! `ConfigEnum` for their choices, and `CommandCatalog` for the commands the CLI and hotkeys run.
//! See the README for how they're used.

#![forbid(unsafe_code)]

use proc_macro::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Fields, LitStr, Type, parse_macro_input};

#[derive(Default)]
struct Options {
    label: Option<String>,
    group: String,
    unit: String,
    aliases: String,
    scale: Option<f64>,
    enabled_by: Option<syn::Ident>,
    order: Option<usize>,
    ignore: bool,
    custom: bool,
    choices: bool,
}
fn options(attrs: &[syn::Attribute]) -> syn::Result<Options> {
    let mut out = Options::default();
    for attr in attrs.iter().filter(|a| a.path().is_ident("setting")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("ignore") {
                out.ignore = true;
            } else if meta.path.is_ident("custom") {
                out.custom = true;
            } else if meta.path.is_ident("choices") {
                out.choices = true;
            } else if meta.path.is_ident("label") {
                out.label = Some(meta.value()?.parse::<LitStr>()?.value());
            } else if meta.path.is_ident("group") {
                out.group = meta.value()?.parse::<LitStr>()?.value();
            } else if meta.path.is_ident("unit") {
                out.unit = meta.value()?.parse::<LitStr>()?.value();
            } else if meta.path.is_ident("aliases") {
                out.aliases = meta.value()?.parse::<LitStr>()?.value();
            } else if meta.path.is_ident("scale") {
                out.scale = Some(meta.value()?.parse::<syn::LitFloat>()?.base10_parse()?);
            } else if meta.path.is_ident("order") {
                out.order = Some(meta.value()?.parse::<syn::LitInt>()?.base10_parse()?);
            } else if meta.path.is_ident("enabled_by") {
                out.enabled_by = Some(syn::parse_str(&meta.value()?.parse::<LitStr>()?.value())?);
            } else {
                return Err(meta.error("unknown setting attribute"));
            }
            Ok(())
        })?;
    }
    Ok(out)
}
fn docs(attrs: &[syn::Attribute]) -> String {
    attrs
        .iter()
        .filter(|a| a.path().is_ident("doc"))
        .filter_map(|a| {
            if let syn::Meta::NameValue(value) = &a.meta
                && let syn::Expr::Lit(value) = &value.value
                && let syn::Lit::Str(value) = &value.lit
            {
                return Some(value.value().trim().to_owned());
            }
            None
        })
        .collect::<Vec<_>>()
        .join("\n")
}
fn label(name: &str) -> String {
    let mut out = String::new();
    let chars: Vec<_> = name.chars().collect();
    for (i, c) in chars.iter().copied().enumerate() {
        if c == '_' {
            out.push(' ');
            continue;
        }
        let next_lower = chars.get(i + 1).is_some_and(|c| c.is_lowercase());
        if c.is_uppercase()
            && i.checked_sub(1)
                .and_then(|prev| chars.get(prev))
                .is_some_and(|prev| prev.is_lowercase() || next_lower && prev.is_uppercase())
        {
            out.push(' ');
        }
        out.push(c);
    }
    if let Some(first) = out.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    out
}
/// Lists a settings struct's fields, with their labels, help (from doc comments), groups and
/// typed read and write functions, for the settings window.
#[proc_macro_derive(ConfigSchema, attributes(setting))]
pub fn schema(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand_schema(input).unwrap_or_else(syn::Error::into_compile_error).into()
}
#[expect(
    clippy::too_many_lines,
    reason = "one pass over the fields, building each descriptor"
)]
fn expand_schema(input: DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let default_group = options(&input.attrs)?.group;
    let name = input.ident;
    let Data::Struct(data) = input.data else {
        return Err(syn::Error::new_spanned(
            name,
            "ConfigSchema requires a named struct",
        ));
    };
    let Fields::Named(fields) = data.fields else {
        return Err(syn::Error::new_spanned(
            name,
            "ConfigSchema requires named fields",
        ));
    };
    let mut descriptors = Vec::new();
    for field in fields.named {
        let opts = options(&field.attrs)?;
        if opts.ignore || field.attrs.iter().any(|a| a.path().is_ident("deprecated")) {
            continue;
        }
        let Some(ident) = field.ident else {
            return Err(syn::Error::new_spanned(
                name,
                "ConfigSchema requires named fields",
            ));
        };
        let key = ident.to_string();
        let title = opts.label.unwrap_or_else(|| label(&key));
        let help = docs(&field.attrs);
        let group = if opts.group.is_empty() {
            default_group.clone()
        } else {
            opts.group
        };
        let unit = opts.unit;
        let aliases = opts.aliases;
        let scale = opts.scale.unwrap_or(1.0);
        if !scale.is_finite() || scale <= 0.0 {
            return Err(syn::Error::new_spanned(
                &ident,
                "scale must be finite and positive",
            ));
        }
        let order = opts.order.unwrap_or(1000 + descriptors.len());
        let ty = field.ty;
        let type_name = if let Type::Path(path) = &ty {
            path.path
                .segments
                .last()
                .map_or_else(String::new, |segment| segment.ident.to_string())
        } else {
            String::new()
        };
        let (kind, read, write) = if opts.custom {
            (quote!(FieldKind::Custom), quote!(None), quote!(None))
        } else if opts.choices {
            (
                quote!(FieldKind::Choice(#ty::CONFIG_CHOICES)),
                quote!(Some(|s: &Self| FieldValue::Choice(s.#ident.config_choice_index()))),
                quote!(Some(|s: &mut Self, value| { if let FieldValue::Choice(index) = value { s.#ident = #ty::from_config_choice(index).ok_or_else(|| "Invalid choice".to_owned())?; Ok(()) } else { Err("Expected a choice".into()) } })),
            )
        } else if type_name == "bool" {
            (
                quote!(FieldKind::Bool),
                quote!(Some(|s: &Self| FieldValue::Bool(s.#ident))),
                quote!(Some(|s: &mut Self, value| { if let FieldValue::Bool(value) = value { s.#ident = value; Ok(()) } else { Err("Expected a boolean".into()) } })),
            )
        } else if [
            "f64", "f32", "usize", "isize", "u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64",
        ]
        .contains(&type_name.as_str())
        {
            let integer = !type_name.starts_with('f');
            let check = if integer {
                quote!(value.fract() == 0.0 && value >= <#ty>::MIN as f64 && value < (<#ty>::MAX as f64 + 1.0))
            } else {
                quote!(value >= <#ty>::MIN as f64 && value <= <#ty>::MAX as f64)
            };
            (
                quote!(FieldKind::Number { integer: #integer }),
                quote!(Some(|s: &Self| FieldValue::Number(s.#ident as f64))),
                quote!(Some(|s: &mut Self, value| { if let FieldValue::Number(value) = value { if !value.is_finite() || !(#check) { return Err("Value is outside the supported range".into()); } s.#ident = value as #ty; Ok(()) } else { Err("Expected a number".into()) } })),
            )
        } else if type_name == "String" {
            (
                quote!(FieldKind::Text),
                quote!(Some(|s: &Self| FieldValue::Text(s.#ident.clone()))),
                quote!(Some(|s: &mut Self, value| { if let FieldValue::Text(value) = value { s.#ident = value; Ok(()) } else { Err("Expected text".into()) } })),
            )
        } else {
            return Err(syn::Error::new_spanned(
                ty,
                "use #[setting(custom)], #[setting(ignore)], or #[setting(choices)] for this field",
            ));
        };
        let enabled = if let Some(enabled) = opts.enabled_by {
            quote!(Some(|s: &Self| s.#enabled))
        } else {
            quote!(None)
        };
        descriptors.push((order, quote!(ConfigField { key: #key, title: #title, help: #help, group: #group, unit: #unit, aliases: #aliases, scale: #scale, kind: #kind, enabled: #enabled, read: #read, write: #write })));
    }
    descriptors.sort_by_key(|(order, _)| *order);
    let descriptors = descriptors.into_iter().map(|(_, descriptor)| descriptor);
    Ok(quote! {
        impl crate::common::config::ConfigSchema for #name {
            fn fields() -> &'static [crate::common::config::ConfigField<Self>] {
                #[allow(unused_imports)]
                use crate::common::config::{ConfigField, FieldKind, FieldValue};
                &[#(#descriptors),*]
            }
        }
    })
}
/// Gives a unit-only enum its choices for the settings window: a label and help per variant,
/// and conversions to and from the chosen index.
#[proc_macro_derive(ConfigEnum, attributes(setting))]
pub fn choices(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand_choices(input).unwrap_or_else(syn::Error::into_compile_error).into()
}
fn expand_choices(input: DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let name = input.ident;
    let Data::Enum(data) = input.data else {
        return Err(syn::Error::new_spanned(name, "ConfigEnum requires an enum"));
    };
    let mut metadata = Vec::new();
    let mut read = Vec::new();
    let mut write = Vec::new();
    for (index, variant) in data.variants.into_iter().enumerate() {
        if !matches!(variant.fields, Fields::Unit) {
            return Err(syn::Error::new_spanned(
                variant,
                "ConfigEnum supports unit variants only",
            ));
        }
        let opts = options(&variant.attrs)?;
        if opts.ignore || opts.custom {
            return Err(syn::Error::new_spanned(
                variant,
                "enum variants cannot be hidden; hide the field instead",
            ));
        }
        let ident = variant.ident;
        let title = opts.label.unwrap_or_else(|| label(&ident.to_string()));
        let help = docs(&variant.attrs);
        metadata.push(quote!((#title, #help)));
        read.push(quote!(Self::#ident => #index));
        write.push(quote!(#index => Some(Self::#ident)));
    }
    Ok(quote! {
        impl #name {
            /// Each choice's label and help, in declaration order.
            pub const CONFIG_CHOICES: &'static [(&'static str, &'static str)] = &[#(#metadata),*];
            /// This choice's position in [`Self::CONFIG_CHOICES`].
            pub fn config_choice_index(&self) -> usize { match self { #(#read),* } }
            /// The choice at `index` in [`Self::CONFIG_CHOICES`], or `None` past the end.
            pub fn from_config_choice(index: usize) -> Option<Self> { match index { #(#write),*, _ => None } }
        }
    })
}

/// Lists a command enum's commands for the settings window and the CLI. The metadata lives on
/// the enum, so there's no second list to keep in step.
/// Payloads use Default unless a useful sample is supplied; aliases opt out explicitly.
#[proc_macro_derive(CommandCatalog, attributes(command))]
#[expect(
    clippy::too_many_lines,
    reason = "one pass over the variants, building every table"
)]
pub fn command_catalog(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let result = (|| -> syn::Result<proc_macro2::TokenStream> {
        let Data::Enum(data) = &input.data else {
            return Err(syn::Error::new_spanned(
                &input,
                "CommandCatalog requires an enum",
            ));
        };
        let mut default_group = 6usize;
        let mut defaults = std::collections::HashMap::<String, syn::Expr>::new();
        for attr in input.attrs.iter().filter(|a| a.path().is_ident("command")) {
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("group") {
                    default_group = meta.value()?.parse::<syn::LitInt>()?.base10_parse()?;
                } else if meta.path.is_ident("defaults") {
                    meta.parse_nested_meta(|field| {
                        let name = field
                            .path
                            .get_ident()
                            .ok_or_else(|| field.error("expected a type name"))?
                            .to_string();
                        defaults.insert(name, field.value()?.parse::<LitStr>()?.parse()?);
                        Ok(())
                    })?;
                } else {
                    return Err(meta.error("unknown catalog attribute"));
                }
                Ok(())
            })?;
        }
        let default_value = |field: &syn::Field| {
            let ty = &field.ty;
            defaults
                .get(&quote!(#ty).to_string())
                .map_or_else(|| quote!(Default::default()), |expr| quote!(#expr))
        };
        let mut entries = Vec::new();
        let mut arguments = Vec::new();
        let mut argument_updates = Vec::new();
        let mut identities = Vec::new();
        let mut schemas = Vec::new();
        for (index, variant) in data.variants.iter().enumerate() {
            let mut title = label(&variant.ident.to_string()).to_lowercase();
            if let Some(first) = title.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            let mut group = default_group;
            let mut order = index;
            let mut sample: Option<syn::Expr> = None;
            let mut skip = false;
            let mut alias = variant.ident.to_string();
            for attr in variant.attrs.iter().filter(|a| a.path().is_ident("command")) {
                attr.parse_nested_meta(|meta| {
                    if meta.path.is_ident("skip") {
                        skip = true;
                    } else if meta.path.is_ident("label") {
                        title = meta.value()?.parse::<LitStr>()?.value();
                    } else if meta.path.is_ident("group") {
                        group = meta.value()?.parse::<syn::LitInt>()?.base10_parse()?;
                    } else if meta.path.is_ident("order") {
                        order = meta.value()?.parse::<syn::LitInt>()?.base10_parse()?;
                    } else if meta.path.is_ident("alias") {
                        alias = meta.value()?.parse::<LitStr>()?.value();
                    } else if meta.path.is_ident("sample") {
                        sample = Some(meta.value()?.parse::<LitStr>()?.parse()?);
                    } else {
                        return Err(meta.error("unknown command attribute"));
                    }
                    Ok(())
                })?;
            }
            let name = &variant.ident;
            let identity = match &variant.fields {
                Fields::Unit => quote!(Self::#name),
                Fields::Named(_) => quote!(Self::#name { .. }),
                Fields::Unnamed(_) => quote!(Self::#name(..)),
            };
            identities.push(quote!(#identity => #alias));
            let fields = variant.fields.iter().enumerate().map(|(index, field)| {
                let name =
                    field.ident.as_ref().map_or_else(|| index.to_string(), ToString::to_string);
                let ty = &field.ty;
                let ty = quote!(#ty).to_string();
                quote!((#name, #ty))
            });
            schemas.push(quote!(#identity => &[#(#fields),*]));
            let kinds = [
                ("Direction", "Direction"),
                ("ResizeOrientation", "Orientation"),
                ("WorkspaceSelector", "Workspace"),
                ("usize", "WorkspaceIndex"),
                ("DisplaySelector", "Display"),
                ("LayoutMode", "Layout"),
                ("String", "Keymap"),
                ("f64", "Number"),
                ("i32", "Integer"),
            ];
            let selected = variant
                .fields
                .iter()
                .enumerate()
                .find_map(|(i, field)| {
                    let Type::Path(ty) = &field.ty else { return None };
                    kinds
                        .iter()
                        .find(|(ty_name, _)| ty.path.is_ident(ty_name))
                        .map(|(_, kind)| (i, field, *kind))
                })
                .or_else(|| {
                    let field = variant.fields.iter().next()?;
                    (variant.fields.len() == 1
                        && matches!(&field.ty, Type::Path(ty) if ty.path.is_ident("bool")))
                    .then_some((0, field, "Backwards"))
                });
            if let Some((index, _, kind)) = selected {
                let kind = syn::Ident::new(kind, name.span());
                let bindings: Vec<_> =
                    (0..variant.fields.len()).map(|i| quote::format_ident!("field_{i}")).collect();
                let value = quote::format_ident!("field_{index}");
                let pattern = if let Fields::Named(fields) = &variant.fields {
                    let names = fields.named.iter().map(|field| &field.ident);
                    quote!(Self::#name { #(#names: #bindings),* })
                } else {
                    quote!(Self::#name(#(#bindings),*))
                };
                let guards = variant
                    .fields
                    .iter()
                    .zip(&bindings)
                    .enumerate()
                    .filter(|(i, _)| *i != index)
                    .map(|(_, (field, binding))| {
                        let ty = &field.ty;
                        quote!(#binding == &<#ty>::default())
                    });
                arguments.push(quote!(#pattern => Some((::ripple_protocol::CommandArgument::#kind(#value.clone()), true #(&& #guards)*))));
                argument_updates.push(quote!((#pattern, ::ripple_protocol::CommandArgument::#kind(value)) => { *#value = value; }));
            }
            if skip {
                continue;
            }
            let sample = sample.map_or_else(
                || match &variant.fields {
                    Fields::Unit => quote!(Self::#name),
                    Fields::Unnamed(fields) => {
                        let values = fields.unnamed.iter().map(&default_value);
                        quote!(Self::#name(#(#values),*))
                    }
                    Fields::Named(fields) => {
                        let names = fields.named.iter().map(|field| &field.ident);
                        let values = fields.named.iter().map(&default_value);
                        quote!(Self::#name { #(#names: #values),* })
                    }
                },
                |expr| quote!(#expr),
            );
            entries.push(quote!((#group, #title, #order, #sample)));
        }
        let name = &input.ident;
        Ok(quote! {
            impl #name {
                /// The command's name on the wire.
                pub fn command_kind(&self) -> &'static str {
                    match self { #(#identities),* }
                }
                /// The command's fields and their types, for building it in the settings window.
                pub fn command_fields(&self) -> &'static [(&'static str, &'static str)] {
                    match self { #(#schemas),* }
                }
                /// The command's one editable argument, and whether it's optional, if it has one.
                pub fn command_argument(&self) -> Option<(::ripple_protocol::CommandArgument, bool)> {
                    match self { #(#arguments,)* _ => None }
                }
                /// The command with its argument replaced by `value`, or `None` if `value` doesn't fit.
                pub fn with_command_argument(&self, value: ::ripple_protocol::CommandArgument) -> Option<Self> {
                    let mut command = self.clone();
                    match (&mut command, value) { #(#argument_updates,)* _ => return None }
                    Some(command)
                }
                /// Every command the settings window offers: its group, label, order and a sample.
                pub fn command_catalog() -> Vec<(usize, &'static str, usize, Self)> {
                    vec![#(#entries),*]
                }
            }
        })
    })();
    result.unwrap_or_else(syn::Error::into_compile_error).into()
}
