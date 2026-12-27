use code_analysis::lang::{ExtractedSymbol, LanguageId, ParseOptions, parse_file_with_options};
use code_analysis::workspace::{IndexTarget, discover_index_targets};
use code_model::{NodeKind, Visibility};
use std::fs;

fn parse(path: &str, source: &str) -> code_analysis::lang::ParsedFile {
    let lang = LanguageId::from_path(path).expect("supported js/jsx path");
    parse_file_with_options(path, lang, source, ParseOptions::default()).expect("parse")
}

fn find<'a>(symbols: &'a [ExtractedSymbol], qualified: &str) -> &'a ExtractedSymbol {
    symbols
        .iter()
        .find(|s| s.qualified_name == qualified)
        .unwrap_or_else(|| {
            panic!(
                "missing {qualified}; got {:?}",
                symbols
                    .iter()
                    .map(|s| &s.qualified_name)
                    .collect::<Vec<_>>()
            )
        })
}

#[test]
fn detects_all_javascript_and_jsx_extensions() {
    for path in ["src/a.js", "src/b.mjs", "src/c.cjs"] {
        let lang = LanguageId::from_path(path);
        assert_eq!(lang, Some(LanguageId::JavaScript), "{path}");
        assert_eq!(lang.unwrap().key(), "js");
        assert!(lang.unwrap().is_compatible_with(LanguageId::TypeScript));
        assert!(lang.unwrap().is_compatible_with(LanguageId::Tsx));
        assert!(lang.unwrap().is_compatible_with(LanguageId::Jsx));
        assert!(!lang.unwrap().is_compatible_with(LanguageId::Rust));
    }

    let jsx = LanguageId::from_path("src/App.jsx");
    assert_eq!(jsx, Some(LanguageId::Jsx));
    assert_eq!(jsx.unwrap().key(), "js");
}

#[test]
fn extracts_js_symbols_visibility_owners_imports_and_calls() {
    let src = r#"
import { helper } from "./helper.js";
const path = require("node:path");

export const MAX_ITEMS = 10;
let activeCount = 0;
var legacyFlag = true;

export function greet(name) {
  const local = name.trim();
  const inner = () => local;
  return helper(inner());
}

export async function* streamItems() {
  yield MAX_ITEMS;
}

export const compute = (x) => x + activeCount;
const build = function (x) {
  return x * 2;
};
var legacyFn = function () {
  return legacyFlag ? 1 : 0;
};

const localHandlers = {
  onOpen() {
    return build(1);
  },
};

export const exportedHandlers = {
  onClose() {
    return legacyFn();
  },
};

export class Widget {
  render() {
    return this.#format();
  }
  #format() {
    return path.join("a", "b");
  }
}

const Lazy = async () => import("./lazy.mjs");
"#;

    let parsed = parse("src/widget.mjs", src);
    assert!(!parsed.has_errors);
    assert!(parsed.type_refs.is_empty());

    let max_items = find(&parsed.symbols, "MAX_ITEMS");
    assert_eq!(max_items.kind, NodeKind::Variable);
    assert_eq!(max_items.subkind.as_deref(), Some("const"));
    assert_eq!(max_items.visibility, Visibility::Public);

    let active = find(&parsed.symbols, "activeCount");
    assert_eq!(active.kind, NodeKind::Variable);
    assert_eq!(active.subkind.as_deref(), Some("let"));
    assert_eq!(active.visibility, Visibility::Private);

    let legacy_flag = find(&parsed.symbols, "legacyFlag");
    assert_eq!(legacy_flag.kind, NodeKind::Variable);
    assert_eq!(legacy_flag.subkind.as_deref(), Some("var"));
    assert_eq!(legacy_flag.visibility, Visibility::Private);

    let greet = find(&parsed.symbols, "greet");
    assert_eq!(greet.kind, NodeKind::Function);
    assert_eq!(greet.visibility, Visibility::Public);
    assert!(greet.body_span.is_some());

    let stream = find(&parsed.symbols, "streamItems");
    assert_eq!(stream.kind, NodeKind::Function);
    assert_eq!(stream.visibility, Visibility::Public);

    for (name, vis) in [
        ("compute", Visibility::Public),
        ("build", Visibility::Private),
        ("legacyFn", Visibility::Private),
        ("Lazy", Visibility::Private),
    ] {
        let sym = find(&parsed.symbols, name);
        assert_eq!(sym.kind, NodeKind::Function, "{name}");
        assert_eq!(sym.visibility, vis, "{name}");
        assert_eq!(
            parsed.symbols.iter().filter(|s| s.name == name).count(),
            1,
            "{name} should not be duplicated as a variable binding"
        );
    }

    let on_open = find(&parsed.symbols, "localHandlers.onOpen");
    assert_eq!(on_open.kind, NodeKind::Method);
    assert_eq!(on_open.owner_name.as_deref(), Some("localHandlers"));
    assert_eq!(on_open.visibility, Visibility::Private);

    let on_close = find(&parsed.symbols, "exportedHandlers.onClose");
    assert_eq!(on_close.kind, NodeKind::Method);
    assert_eq!(on_close.owner_name.as_deref(), Some("exportedHandlers"));
    assert_eq!(on_close.visibility, Visibility::Public);

    let widget = find(&parsed.symbols, "Widget");
    assert_eq!(widget.kind, NodeKind::Class);
    assert_eq!(widget.visibility, Visibility::Public);

    let render = find(&parsed.symbols, "Widget.render");
    assert_eq!(render.kind, NodeKind::Method);
    assert_eq!(render.owner_name.as_deref(), Some("Widget"));
    assert_eq!(render.visibility, Visibility::Public);

    let format = find(&parsed.symbols, "Widget.#format");
    assert_eq!(format.kind, NodeKind::Method);
    assert_eq!(format.owner_name.as_deref(), Some("Widget"));
    assert_eq!(format.visibility, Visibility::Private);

    for local in ["local", "inner"] {
        assert!(
            parsed.symbols.iter().all(|s| s.name != local),
            "unexpected local symbol {local}"
        );
    }

    let imports: Vec<&str> = parsed.imports.iter().map(|i| i.source.as_str()).collect();
    assert_eq!(imports, vec!["./helper.js", "node:path", "./lazy.mjs"]);

    let calls: Vec<(&str, Option<&str>)> = parsed
        .calls
        .iter()
        .map(|c| (c.callee.as_str(), c.qualifier.as_deref()))
        .collect();
    assert!(calls.contains(&("helper", None)), "{calls:?}");
    assert!(calls.contains(&("trim", Some("name"))), "{calls:?}");
    assert!(calls.contains(&("join", Some("path"))), "{calls:?}");
    assert!(calls.contains(&("#format", Some("this"))), "{calls:?}");
}

#[test]
fn extracts_jsx_component_calls_and_tolerates_jsx_ampersand() {
    let src = r#"
import { Panel } from "./Panel.jsx";
import UI from "./ui";

export const App = () => {
  const onClick = () => console.log("hi");
  return (
    <main onClick={onClick}>
      <h1>Terms & Conditions</h1>
      <Panel />
      <UI.Badge label="ok" />
    </main>
  );
};
"#;
    let parsed = parse("src/App.jsx", src);
    assert!(!parsed.has_errors, "bare `&` in JSX should be tolerated");
    assert!(parsed.symbols.iter().all(|s| s.name != "onClick"));

    let callees: Vec<&str> = parsed.calls.iter().map(|c| c.callee.as_str()).collect();
    assert!(callees.contains(&"Panel"), "{callees:?}");
    assert!(callees.contains(&"Badge"), "{callees:?}");
    assert!(!callees.contains(&"main"), "{callees:?}");
    assert!(!callees.contains(&"h1"), "{callees:?}");
}

#[test]
fn extracts_jsx_components_in_plain_js_files_and_cjs_imports() {
    let src = r#"
const { Card } = require("./card");

function Page() {
  return <div><Card /></div>;
}

module.exports = { Page };
"#;
    let parsed = parse("src/page.cjs", src);
    assert!(!parsed.has_errors);
    let imports: Vec<&str> = parsed.imports.iter().map(|i| i.source.as_str()).collect();
    assert_eq!(imports, vec!["./card"]);
    assert!(parsed.calls.iter().any(|c| c.callee == "Card"));
}

#[test]
fn matches_js_and_cross_ecosystem_imports_conservatively() {
    let adapter = LanguageId::JavaScript.adapter();
    let roots = vec!["packages/acme-ui".to_string()];

    assert!(adapter.import_matches_file(
        "apps/web/src/App.jsx",
        "apps/web/src/components/Button/index.js",
        "Button",
        &["./components/Button"],
        &roots,
    ));
    assert!(adapter.import_matches_file(
        "apps/web/src/App.jsx",
        "apps/web/src/util.ts",
        "format",
        &["./util"],
        &roots,
    ));
    assert!(adapter.import_matches_file(
        "apps/web/src/App.js",
        "packages/acme-ui/src/Panel.jsx",
        "Panel",
        &["@acme/ui"],
        &roots,
    ));
    assert!(!adapter.import_matches_file(
        "apps/web/src/App.js",
        "apps/web/src/other.js",
        "helper",
        &["./helper"],
        &roots,
    ));
}

#[test]
fn discovers_jsconfig_and_js_only_workspace_targets() {
    let dir = std::env::temp_dir().join(format!("topo_code_js_ws_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);

    fs::create_dir_all(dir.join("apps/web/src")).unwrap();
    fs::write(dir.join("apps/web/jsconfig.json"), "{}\n").unwrap();
    fs::write(
        dir.join("apps/web/src/App.jsx"),
        "export const App = () => null;\n",
    )
    .unwrap();

    let targets = discover_index_targets(&dir);
    assert_eq!(
        targets,
        vec![IndexTarget {
            pack_id: "typescript",
            root: "apps/web".to_string(),
        }]
    );

    let _ = fs::remove_dir_all(&dir);
}
