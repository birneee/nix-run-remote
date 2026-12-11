use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::nix::LocalNix;

const RESOLVE_NIX: &str = include_str!("resolve.nix");

pub struct Program {
    /// absolute path of the executable; none for a store path, as `nix run` has none
    pub path: Option<String>,
    /// the store path that contains it
    pub store_path: String,
    /// the built store paths the program needs
    pub roots: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Resolved {
    Program {
        program: String,
        /// string context of `program`: store path → what to build
        context: BTreeMap<String, ContextElement>,
    },
    Error {
        error: String,
    },
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ContextElement {
    all_outputs: bool,
    outputs: Vec<String>,
}

/// A store path as installable, as `nix shell` takes it
pub fn is_store_path(installable: &str) -> bool {
    installable.starts_with("/nix/store/")
}

/// Evaluates the installable and builds exactly the outputs in the string context of its program; a store
/// path is only realised
// TODO building on the host
pub fn build(nix: &LocalNix, installable: &str) -> Result<Program> {
    if is_store_path(installable) {
        let roots = realise(nix, &[installable.to_owned()])?;
        return Ok(Program {
            path: None,
            store_path: roots[0].clone(),
            roots,
        });
    }
    let (flake_ref, fragment) = installable.split_once('#').unwrap_or((installable, ""));
    let system = nix.output(&["config", "show", "system"])?;
    let apply = format!(
        "({RESOLVE_NIX}) {}",
        nix_list(&attr_paths(fragment, system.trim()))
    );
    let outputs = format!("{flake_ref}#.");
    let resolved = nix.output(&["eval", "--json", &outputs, "--apply", &apply])?;
    let (program, context) = match serde_json::from_str(&resolved)
        .with_context(|| format!("invalid result of resolve.nix: {resolved}"))?
    {
        Resolved::Program { program, context } => (program, context),
        Resolved::Error { error } => bail!("flake '{flake_ref}' {error}"),
    };
    if context.is_empty() {
        bail!("program '{program}' is not in the Nix store");
    }

    let installables = context
        .iter()
        .map(|(path, element)| derived_path(path, element))
        .collect::<Vec<_>>();
    let roots = realise(nix, &installables)?;
    let store_path = roots
        .iter()
        .find(|root| program.starts_with(&format!("{root}/")))
        .with_context(|| format!("program '{program}' is not in the Nix store"))?
        .clone();
    Ok(Program {
        path: Some(program),
        store_path,
        roots,
    })
}

/// `nix build`s the installables, returns their store paths
fn realise(nix: &LocalNix, installables: &[String]) -> Result<Vec<String>> {
    let mut arguments = vec!["build", "--no-link", "--print-out-paths"];
    arguments.extend(installables.iter().map(String::as_str));
    Ok(nix.output(&arguments)?.lines().map(str::to_owned).collect())
}

/// `nix build` installable of a string context element: only the outputs it needs
fn derived_path(path: &str, element: &ContextElement) -> String {
    if element.all_outputs {
        format!("{path}^*")
    } else if element.outputs.is_empty() {
        path.to_owned()
    } else {
        format!("{path}^{}", element.outputs.join(","))
    }
}

/// Attribute paths to try, in order (`CmdRun::getDefaultFlakeAttrPaths/Prefixes`, nix/src/nix/run.cc)
fn attr_paths(fragment: &str, system: &str) -> Vec<Vec<String>> {
    // TODO quoted attribute names
    let split = |path: &str| path.split('.').map(str::to_owned).collect::<Vec<_>>();
    if let Some(absolute) = fragment.strip_prefix('.') {
        return vec![split(absolute)];
    }
    if fragment.is_empty() {
        return [
            format!("apps.{system}.default"),
            format!("defaultApp.{system}"),
            format!("packages.{system}.default"),
            format!("defaultPackage.{system}"),
        ]
        .iter()
        .map(|path| split(path))
        .collect();
    }
    ["apps", "packages", "legacyPackages"]
        .iter()
        .map(|prefix| split(&format!("{prefix}.{system}.{fragment}")))
        .collect()
}

/// Nix list of lists of strings, e.g. `[ [ "apps" "x86_64-linux" "hello" ] ]`
fn nix_list(paths: &[Vec<String>]) -> String {
    let string = |value: &String| {
        let escaped = value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('$', "\\$");
        format!("\"{escaped}\"")
    };
    let list = |items: Vec<String>| format!("[ {} ]", items.join(" "));
    list(
        paths
            .iter()
            .map(|path| list(path.iter().map(string).collect()))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(paths: &[&str]) -> Vec<Vec<String>> {
        paths
            .iter()
            .map(|path| path.split('.').map(str::to_owned).collect())
            .collect()
    }

    /// resolve.nix applied to the attribute paths of `nixpkgs#hello`-like `fragment` and to `outputs`
    fn resolve(fragment: &str, outputs: &str) -> serde_json::Value {
        let directory = tempfile::tempdir().unwrap();
        let expression = format!(
            "({RESOLVE_NIX}) {} ({outputs})",
            nix_list(&attr_paths(fragment, "s"))
        );
        let output = std::process::Command::new(format!("{}/bin/nix", crate::nix::NIX_PACKAGE))
            .args([
                "--extra-experimental-features",
                "nix-command",
                "eval",
                "--json",
            ])
            .args([
                "--store",
                &format!("local?root={}", directory.path().display()),
            ])
            .args(["--expr", &expression])
            .env("HOME", directory.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    const PACKAGE: &str = r#"derivation { name = "tool-1.0"; system = "s"; builder = "b"; } // { "#;

    #[test]
    fn resolves_apps_before_packages_without_evaluating_them() {
        let resolved = resolve(
            "hello",
            r#"{ apps.s.hello = { type = "app"; program = "/nix/store/x/bin/hello"; }; packages = throw "evaluated"; }"#,
        );
        assert_eq!(resolved["program"], "/nix/store/x/bin/hello");
    }

    #[test]
    fn resolves_the_main_program_of_the_default_package() {
        let resolved = resolve(
            "",
            &format!(r#"{{ packages.s.default = {PACKAGE} meta.mainProgram = "main"; }}; }}"#),
        );
        let program = resolved["program"].as_str().unwrap();
        assert!(program.ends_with("-tool-1.0/bin/main"), "{program}");
        let context = resolved["context"].as_object().unwrap();
        assert_eq!(context.len(), 1);
        assert_eq!(context.values().next().unwrap()["outputs"][0], "out");
    }

    #[test]
    fn resolves_the_program_from_the_package_name() {
        let resolved = resolve(
            "tool",
            &format!("{{ legacyPackages.s.tool = {PACKAGE} }}; }}"),
        );
        let program = resolved["program"].as_str().unwrap();
        assert!(program.ends_with("-tool-1.0/bin/tool"), "{program}");
    }

    #[test]
    fn reports_missing_and_unsupported_outputs() {
        assert_eq!(
            resolve("nope", "{ }")["error"],
            "does not provide attribute 'apps.s.nope', 'packages.s.nope' or 'legacyPackages.s.nope'"
        );
        assert_eq!(
            resolve(".lib", "{ lib = { }; }")["error"],
            "output 'lib' is neither an app nor a derivation"
        );
    }

    #[test]
    fn default_attr_paths() {
        assert_eq!(
            attr_paths("", "x86_64-linux"),
            paths(&[
                "apps.x86_64-linux.default",
                "defaultApp.x86_64-linux",
                "packages.x86_64-linux.default",
                "defaultPackage.x86_64-linux",
            ])
        );
    }

    #[test]
    fn prefixed_attr_paths() {
        assert_eq!(
            attr_paths("hello", "x86_64-linux"),
            paths(&[
                "apps.x86_64-linux.hello",
                "packages.x86_64-linux.hello",
                "legacyPackages.x86_64-linux.hello",
            ])
        );
    }

    #[test]
    fn absolute_attr_path() {
        assert_eq!(attr_paths(".foo.bar", "x86_64-linux"), paths(&["foo.bar"]));
    }

    #[test]
    fn escapes_nix_strings() {
        assert_eq!(
            nix_list(&[vec!["a".to_owned(), "\"${b}\\".to_owned()]]),
            r#"[ [ "a" "\"\${b}\\" ] ]"#
        );
    }

    #[test]
    fn builds_only_needed_outputs() {
        let element = |all_outputs, outputs: &[&str]| ContextElement {
            all_outputs,
            outputs: outputs.iter().map(|output| output.to_string()).collect(),
        };
        assert_eq!(
            derived_path("/nix/store/x.drv", &element(false, &["out", "lib"])),
            "/nix/store/x.drv^out,lib"
        );
        assert_eq!(
            derived_path("/nix/store/x.drv", &element(true, &[])),
            "/nix/store/x.drv^*"
        );
        assert_eq!(
            derived_path("/nix/store/x-src", &element(false, &[])),
            "/nix/store/x-src"
        );
    }
}
