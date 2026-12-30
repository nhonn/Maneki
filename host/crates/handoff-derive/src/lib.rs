//! `#[derive(Handoff)]`: every field of a host actor says what a new host does with it
//! (docs/plans/host-handoff-state.md#every-field-classified-checked-by-the-compiler):
//!
//! - `#[handoff(durable)]`: written to the database as it changes, read back by the next host;
//! - `#[handoff(derived = "how")]`: recomputed, or asked again of its owner, never stored;
//! - `#[handoff(live = "intent")]`: a connection or a running future, whose intent is stored instead.
//!
//! A field without one, or with more than one, doesn't build. The derive adds no code of its own.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use syn::{Data, DeriveInput, Fields, LitStr, parse_macro_input};

const CHOICES: &str = "#[handoff(durable)], #[handoff(derived = \"how\")] or #[handoff(live = \"intent\")] \
    (docs/plans/host-handoff-state.md#every-field-classified-checked-by-the-compiler)";

#[proc_macro_derive(Handoff, attributes(handoff))]
pub fn derive(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand(&input).unwrap_or_else(syn::Error::into_compile_error).into()
}

/// What a field is to a new host.
#[derive(Debug, PartialEq, Eq)]
enum Class {
    Durable,
    Derived,
    Live,
}

fn expand(input: &DeriveInput) -> syn::Result<Tokens> {
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new_spanned(&input.ident, "Handoff is for structs"));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(syn::Error::new_spanned(&input.ident, "Handoff is for structs with named fields"));
    };
    let mut errors: Option<syn::Error> = None;
    for field in &fields.named {
        if let Err(error) = class(field) {
            match &mut errors {
                Some(all) => all.combine(error),
                None => errors = Some(error),
            }
        }
    }
    errors.map_or_else(|| Ok(Tokens::new()), Err)
}

/// The class `field`'s one `#[handoff(…)]` gives it.
fn class(field: &syn::Field) -> syn::Result<Class> {
    let name = field.ident.as_ref().expect("a named field has a name");
    let mut attrs = field.attrs.iter().filter(|attr| attr.path().is_ident("handoff"));
    let (Some(attr), None) = (attrs.next(), attrs.next()) else {
        return Err(syn::Error::new_spanned(field, format!("`{name}` needs exactly one of {CHOICES}")));
    };
    let mut class = None;
    attr.parse_nested_meta(|meta| {
        if class.is_some() {
            return Err(meta.error(format!("one class only: {CHOICES}")));
        }
        let found = if meta.path.is_ident("durable") {
            Class::Durable
        } else if meta.path.is_ident("derived") {
            Class::Derived
        } else if meta.path.is_ident("live") {
            Class::Live
        } else {
            return Err(meta.error(format!("unknown class; use {CHOICES}")));
        };
        if found != Class::Durable {
            let why: LitStr = meta.value()?.parse()?;
            if why.value().trim().is_empty() {
                return Err(syn::Error::new_spanned(why, "say how the next host gets it"));
            }
        }
        class = Some(found);
        Ok(())
    })?;
    class.ok_or_else(|| syn::Error::new_spanned(attr, format!("say which: {CHOICES}")))
}
