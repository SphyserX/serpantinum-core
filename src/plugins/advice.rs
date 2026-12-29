//! What an author should know about a plugin that works: programs it does not name, texts without a
//! translation and shell versions it does not run on. It reads the plugin's own code, so all of it is
//! only a warning.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use regex::Regex;
use semver::{Version, VersionReq};
use serde_json::{Map, Value as Json};

use super::manifest::{Issue, Validation, program_name};

const PERMISSIONS: &[&str] = &[
    "media",
    "audio",
    "brightness",
    "system",
    "network",
    "weather",
    "location",
    "compositor",
    "notifications",
    "clipboard",
    "wallpaper",
    "theme-control",
    "power",
    "shell-settings",
    "ipc",
    "exec",
];
/// Contributions, and members of the `plugin` object, that shells before a version do not have
static NEWER_CONTRIBUTIONS: &[(&str, Version)] = &[
    ("settingsTabs", Version::new(2, 8, 1)),
    ("settingsCards", Version::new(2, 8, 2)),
    ("additions", Version::new(2, 8, 3)),
];
static NEWER_MEMBERS_SINCE: Version = Version::new(2, 8, 3);
const NEWER_MEMBERS: &str =
    r"\bplugin\.(run|shell|brightness|osd|audio\.apps|system\.(?:username|avatar)|weather\.(?:loading|refresh))\b";
const MAX_CODE_BYTES: u64 = 1024 * 1024;
const SHOWN: usize = 5;

/// Adds the warnings about the plugin in `dir` that need a look at its code and translations
pub fn advise(validation: &mut Validation, dir: &Path) {
    let Some(Json::Object(manifest)) = &validation.manifest else { return };
    let mut code = String::new();
    read_code(dir, &mut code);
    let mut warnings = Vec::new();
    check_permissions(manifest, &mut warnings);
    check_programs(manifest, &code, &mut warnings);
    check_version(manifest, &code, &mut warnings);
    check_texts(manifest, &code, dir, &mut warnings);
    validation.warnings.extend(warnings);
}

/// Appends every `.qml` and `.js` file below `dir` to `code`, without the lines that are comments
fn read_code(dir: &Path, code: &mut String) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let path = entry.path();
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if kind.is_dir() {
            read_code(&path, code);
        } else if kind.is_file()
            && path.extension().is_some_and(|e| e == "qml" || e == "js")
            && entry.metadata().is_ok_and(|m| m.len() <= MAX_CODE_BYTES)
            && let Ok(text) = fs::read_to_string(&path)
        {
            for line in text.lines().filter(|line| !line.trim_start().starts_with("//")) {
                code.push_str(line);
                code.push('\n');
            }
        }
    }
}

/// Everything the first group of `pattern` that matched holds, sorted and once each
fn captures(pattern: &str, code: &str) -> BTreeSet<String> {
    let regex = Regex::new(pattern).expect("a valid pattern");
    regex
        .captures_iter(code)
        .filter_map(|found| found.iter().skip(1).flatten().next().map(|text| text.as_str().to_owned()))
        .collect()
}

/// The first few names, and how many more there are
fn shorten<'a>(names: impl IntoIterator<Item = &'a String>) -> String {
    let names: Vec<&str> = names.into_iter().map(String::as_str).collect();
    let shown = names[..names.len().min(SHOWN)].join(", ");
    if names.len() > SHOWN { format!("{shown} and {} more", names.len() - SHOWN) } else { shown }
}

fn check_permissions(manifest: &Map<String, Json>, warnings: &mut Vec<Issue>) {
    let unknown: BTreeSet<String> =
        strings(manifest, "permissions").filter(|p| !PERMISSIONS.contains(&p.as_str())).collect();
    if !unknown.is_empty() {
        warnings.push(Issue::new("permissions", format!("the shell does not know {}", shorten(&unknown))));
    }
}

fn check_programs(manifest: &Map<String, Json>, code: &str, warnings: &mut Vec<Issue>) {
    if !strings(manifest, "permissions").any(|p| p == "exec") {
        return;
    }
    let mut used = captures(r#"\bplugin\.(?:exec|run)\(\s*\[\s*(?:"([^"\\]+)"|'([^'\\]+)')"#, code);
    used.retain(|program| !program.contains('/'));
    let Some(listed) = manifest.get("programs") else {
        let example = if used.is_empty() { String::new() } else { format!(" ({})", shorten(&used)) };
        let message = format!("list the programs it runs{example}, so users see them and whether they are installed");
        warnings.push(Issue::new("programs", message));
        return;
    };
    let listed: Vec<&str> = listed.as_array().into_iter().flatten().filter_map(program_name).collect();
    used.retain(|program| !listed.contains(&program.as_str()));
    if !used.is_empty() {
        warnings.push(Issue::new("programs", format!("it also runs {}", shorten(&used))));
    }
}

/// Something the plugin uses may be missing in the oldest shell its `serpantinum` allows
fn check_version(manifest: &Map<String, Json>, code: &str, warnings: &mut Vec<Issue>) {
    let requirement = match manifest.get("serpantinum").and_then(Json::as_str) {
        None => VersionReq::STAR,
        Some(text) => match VersionReq::parse(text) {
            Ok(requirement) => requirement,
            Err(_) => return,
        },
    };
    let too_old = |since: &Version| requirement.matches(&Version::new(since.major, since.minor, since.patch - 1));
    let mut needed: Option<&Version> = None;
    let mut features = BTreeSet::new();
    let contributes = manifest.get("contributes");
    for (kind, since) in NEWER_CONTRIBUTIONS {
        if contributes.is_some_and(|c| c.get(kind).is_some()) && too_old(since) {
            features.insert((*kind).to_owned());
            needed = needed.max(Some(since));
        }
    }
    if too_old(&NEWER_MEMBERS_SINCE) {
        let members = captures(NEWER_MEMBERS, code);
        if !members.is_empty() {
            features.extend(members.iter().map(|member| format!("plugin.{member}")));
            needed = Some(&NEWER_MEMBERS_SINCE);
        }
    }
    if let Some(version) = needed {
        let message = format!("should be \">={version}\", because older shells do not have {}", shorten(&features));
        warnings.push(Issue::new("serpantinum", message));
    }
}

fn check_texts(manifest: &Map<String, Json>, code: &str, dir: &Path, warnings: &mut Vec<Issue>) {
    let mut used = captures(r#"\bplugin\.t\(\s*(?:"([^"\\]+)"|'([^'\\]+)')\s*[,)]"#, code);
    for value in ["name", "description", "contributes"].iter().filter_map(|key| manifest.get(*key)) {
        collect_keys(value, &mut used);
    }
    let Some(folder) = manifest.get("i18n").and_then(Json::as_str) else {
        let message = if used.is_empty() {
            "there is no folder with translations, so its texts are in one language".to_owned()
        } else {
            format!("there is no folder with translations, but it uses {}", shorten(&used))
        };
        warnings.push(Issue::new("i18n", message));
        return;
    };
    let folder = dir.join(folder);
    let read = |path: &Path| serde_json::from_str::<Json>(&fs::read_to_string(path).ok()?).ok();
    let Some(english) = read(&folder.join("en.json")) else { return };
    used.retain(|key| !has_text(&english, key));
    if !used.is_empty() {
        warnings.push(Issue::new("i18n", format!("en.json has no {}", shorten(&used))));
    }
    let mut keys = Vec::new();
    collect_texts(&english, "", &mut keys);
    // A name is often the same in every language, and the shell shows the English one
    let name = manifest.get("name").and_then(Json::as_str).and_then(|name| name.strip_prefix('@'));
    keys.retain(|key| Some(key.as_str()) != name);
    let mut incomplete = BTreeSet::new();
    for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "en.json" || path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let Some(catalogue) = read(&path) else {
            warnings.push(Issue::new("i18n", format!("{name} is not valid JSON")));
            continue;
        };
        let missing = keys.iter().filter(|key| !has_text(&catalogue, key)).count();
        if missing > 0 {
            incomplete.insert(format!("{name} ({missing})"));
        }
    }
    if !incomplete.is_empty() {
        let message = format!("texts of en.json are missing in {}", shorten(&incomplete));
        warnings.push(Issue::new("i18n", message));
    }
}

fn strings(manifest: &Map<String, Json>, key: &str) -> impl Iterator<Item = String> {
    let items = manifest.get(key).and_then(Json::as_array).cloned().unwrap_or_default();
    items.into_iter().filter_map(|item| item.as_str().map(str::to_owned))
}

/// Every `@key` in `value`
fn collect_keys(value: &Json, keys: &mut BTreeSet<String>) {
    match value {
        Json::String(text) => {
            if let Some(key) = text.strip_prefix('@').filter(|key| !key.is_empty()) {
                keys.insert(key.to_owned());
            }
        }
        Json::Array(items) => items.iter().for_each(|item| collect_keys(item, keys)),
        Json::Object(map) => map.values().for_each(|item| collect_keys(item, keys)),
        _ => {}
    }
}

/// The dotted path of every text in `catalogue`
fn collect_texts(catalogue: &Json, path: &str, keys: &mut Vec<String>) {
    let Json::Object(map) = catalogue else { return };
    for (name, value) in map {
        let key = if path.is_empty() { name.clone() } else { format!("{path}.{name}") };
        if value.is_string() {
            keys.push(key);
        } else {
            collect_texts(value, &key, keys);
        }
    }
}

/// Finds `key` the way the shell does: as it is, or as a dotted path
fn has_text(catalogue: &Json, key: &str) -> bool {
    catalogue.get(key).is_some_and(Json::is_string)
        || key.split('.').try_fold(catalogue, |value, part| value.get(part)).is_some_and(Json::is_string)
}
