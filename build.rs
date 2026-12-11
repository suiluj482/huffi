use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let source = PathBuf::from("data/nerdfont/glyphnames.json");
    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-changed=build.rs");

    let raw = fs::read_to_string(&source).expect("read data/nerdfont/glyphnames.json");
    let parsed: serde_json::Value =
        serde_json::from_str(&raw).expect("parse data/nerdfont/glyphnames.json");
    let object = parsed
        .as_object()
        .expect("glyphnames.json must be a JSON object");

    let mut icons: BTreeMap<String, char> = BTreeMap::new();
    for (name, value) in object {
        if name == "METADATA" {
            continue;
        }
        let code = value
            .get("code")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_else(|| panic!("missing code for icon {name}"));
        let cp = u32::from_str_radix(code, 16)
            .unwrap_or_else(|_| panic!("invalid hex code {code:?} for icon {name}"));
        let ch = char::from_u32(cp)
            .unwrap_or_else(|| panic!("invalid unicode scalar {code:?} for icon {name}"));
        icons.insert(name.clone(), ch);
    }

    let mut out = String::new();
    out.push_str("pub struct NerdIcon { pub name: &'static str, pub ch: char }\n\n");
    out.push_str("pub static ICONS: &[NerdIcon] = &[\n");
    for (name, ch) in &icons {
        let name = name.replace('\\', "\\\\").replace('"', "\\\"");
        let cp = *ch as u32;
        out.push_str(&format!(
            "    NerdIcon {{ name: \"{name}\", ch: '\\u{{{cp:x}}}' }},\n"
        ));
    }
    out.push_str("];\n");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("nerdfont_icons.rs"), out).expect("write generated nerdfont icons");
}
