//! The `attributes(...)` template function with Blade's boolean attributes, so a component
//! ported from Blade prints `required="required"` as `ComponentAttributeBag::__toString` does,
//! not laravel-rust's bare `required`.
//!
//! It wraps laravel-rust's own `attributes`, which keeps merging, `class` and `style`, escaping,
//! `only` and `except`: only the caller's map changes, its `true` values becoming the attribute's
//! name (or `""` for `x-data` and `wire:*`, as Blade does). A `true` default given to `.merge`
//! still prints bare, which is what a ported `@disabled($disabled)` needs.

use laravel::view::minijinja::value::{Rest, Value, ValueKind};
use laravel::view::minijinja::{Environment, Error, State};

/// Replaces `attributes` on `environment`; does nothing if laravel-rust did not register it.
pub fn register(environment: &mut Environment<'static>) {
    let Some(original) = environment
        .globals()
        .find(|(name, _)| *name == "attributes")
        .map(|(_, value)| value)
    else {
        return;
    };
    environment.add_function(
        "attributes",
        move |state: &State, args: Rest<Value>| -> Result<Value, Error> {
            let args: Vec<Value> = args.iter().map(blade_flags).collect::<Result<_, _>>()?;
            original.call(state, &args)
        },
    );
}

/// `given` with its `true` values written as Blade writes them; anything but a map (attributes
/// forwarded by a wrapping component, `none`) is returned as it is.
fn blade_flags(given: &Value) -> Result<Value, Error> {
    if given.kind() != ValueKind::Map {
        return Ok(given.clone());
    }
    let mut pairs = Vec::new();
    for name in given.try_iter()? {
        let value = given.get_item(&name)?;
        let value = if value.kind() == ValueKind::Bool && value.is_true() {
            Value::from(blade_true(&name.to_string()))
        } else {
            value
        };
        pairs.push((name, value));
    }
    Ok(Value::from_iter(pairs))
}

/// What `ComponentAttributeBag::__toString` prints for a `true` attribute.
fn blade_true(name: &str) -> String {
    if name == "x-data" || name.starts_with("wire:") {
        String::new()
    } else {
        name.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Renders `template` with a stand-in for laravel-rust's `attributes` that prints the map it
    /// receives, since laravel-rust's environment is only built inside an app.
    fn render(template: &str) -> String {
        let mut environment = Environment::new();
        environment.add_function("attributes", |given: Value| {
            let mut printed = Vec::new();
            for name in given.try_iter().unwrap() {
                printed.push(format!("{name}={:?}", given.get_item(&name).unwrap()));
            }
            printed.join(" ")
        });
        register(&mut environment);
        environment.render_str(template, ()).unwrap()
    }

    #[test]
    fn true_becomes_the_attribute_name_in_the_callers_order() {
        assert_eq!(
            render(r#"{{ attributes({"id": "email", "required": true, "autofocus": true, "x": false}) }}"#),
            r#"id="email" required="required" autofocus="autofocus" x=False"#
        );
    }

    #[test]
    fn alpine_and_livewire_flags_are_empty() {
        assert_eq!(
            render(r#"{{ attributes({"x-data": true, "wire:loading": true}) }}"#),
            r#"x-data="" wire:loading="""#
        );
    }

    #[test]
    fn without_laravel_rusts_attributes_nothing_is_registered() {
        let mut environment = Environment::new();
        register(&mut environment);
        assert!(environment.globals().all(|(name, _)| name != "attributes"));
    }
}
