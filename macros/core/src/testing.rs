use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{FnArg, Ident, ItemFn, Path, Token};

use crate::syntax;

pub(crate) struct Args {
    app: Option<Path>,
}

impl Parse for Args {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        if input.is_empty() {
            return Ok(Self { app: None });
        }
        let name: Ident = input.parse()?;
        if name != "app" {
            return Err(syn::Error::new(name.span(), "expected `app = path::to::factory`"));
        }
        input.parse::<Token![=]>()?;
        let app = input.parse()?;
        if input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
        }
        if !input.is_empty() {
            return Err(input.error("expected only `app = path::to::factory`"));
        }
        Ok(Self { app: Some(app) })
    }
}

pub(crate) fn expand(args: Args, function: ItemFn) -> syn::Result<TokenStream> {
    let signature = &function.sig;
    if !syntax::is_plain(signature) {
        return Err(syn::Error::new_spanned(
            signature,
            "tests must be safe, non-const Rust functions without generic parameters",
        ));
    }
    if signature.inputs.len() > 1 || signature.inputs.iter().any(|arg| matches!(arg, FnArg::Receiver(_))) {
        return Err(syn::Error::new_spanned(
            &signature.inputs,
            "tests take no arguments or one `Application` argument",
        ));
    }
    // A test that names a factory runs in its application's scope, even without the argument...
    let takes_application = !signature.inputs.is_empty();
    let scoped = takes_application || args.app.is_some();
    if !scoped && signature.asyncness.is_none() {
        return Ok(quote! {
            #[::core::prelude::v1::test]
            #function
        });
    }

    let ItemFn { attrs, vis, sig, block } = function;
    let name = &sig.ident;
    let output = &sig.output;
    let application = Ident::new("application", Span::mixed_site());
    let argument = takes_application.then(|| quote! { #application });
    // Boxed, so that what runs a test is compiled once per return type and not once per test...
    let future = if sig.asyncness.is_some() {
        quote! { ::std::boxed::Box::pin(#name(#argument)) }
    } else {
        quote! { ::std::boxed::Box::pin(async move { #name(#argument) }) }
    };
    let run = if scoped {
        let factory = args
            .app
            .map_or_else(|| quote! { ::app::testing::create }, |path| quote! { #path });
        let parameter = argument.unwrap_or_else(|| quote! { _ });
        quote! {
            ::laravel::testing::__run_scoped(
                || #factory(),
                ::core::concat!(::core::module_path!(), "::", ::core::stringify!(#name)),
                |#parameter: ::laravel::Application| #future,
            )
        }
    } else {
        quote! { ::laravel::testing::__run_boxed(#future) }
    };

    Ok(quote! {
        #(#attrs)*
        #[::core::prelude::v1::test]
        #vis fn #name() #output {
            #sig #block
            #run
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expansion(args: &str, function: &str) -> syn::Result<TokenStream> {
        expand(syn::parse_str(args)?, syn::parse_str(function)?)
    }

    #[test]
    fn invalid_signatures_have_actionable_errors() {
        for (args, function, expected) in [
            ("flavor = current_thread", "async fn example() {}", "expected `app ="),
            (
                "",
                "fn example(a: Application, b: Application) {}",
                "one `Application` argument",
            ),
            ("", "fn example<T>() {}", "generic parameters"),
            ("", "unsafe fn example() {}", "safe, non-const Rust functions"),
        ] {
            let error = match expansion(args, function) {
                Err(error) => error,
                Ok(_) => panic!("invalid test was accepted: {function}"),
            };
            assert!(error.to_string().contains(expected), "{error}");
        }
    }
}
