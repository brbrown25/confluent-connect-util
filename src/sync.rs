//! Refreshes the connector catalog from the public Confluent documentation.
//!
//! Only built with the `sync` feature. Run it from the repository root:
//! `cargo run --features sync -- sync`

use crate::connectors::{CatalogEntry, CatalogOption};
use crate::error::ConnectUtilError;
use crate::types::ConnectorType;
use scraper::{ElementRef, Html, Selector};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

const DOCS: &str = "https://docs.confluent.io";
const CLOUD_BASE: &str = "https://docs.confluent.io/cloud/current/connectors/";
const OSS_BASE: &str = "https://docs.confluent.io/kafka-connectors/";
const PARALLEL_REQUESTS: usize = 8;
const ATTEMPTS: u32 = 3;

/// A page needs this many documented options to count as a configuration reference.
const MIN_OPTIONS: usize = 5;

/// Manual corrections, applied on top of what the documentation says.
#[derive(Debug, Default, Deserialize)]
struct Overrides {
    cloud: BTreeMap<String, Override>,
    oss: BTreeMap<String, Override>,
}

/// Corrections for one connector class, or for all of them under the key `*`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Override {
    #[serde(default)]
    required: Vec<String>,
    #[serde(default)]
    not_required: Vec<String>,
    /// Replaces the documented valid values. An empty list accepts any value.
    #[serde(default)]
    valid_values: BTreeMap<String, Vec<String>>,
}

struct Page {
    url: String,
    html: String,
}

/// Downloads the documentation and rewrites `cloud.json` and `oss.json` in `catalog_dir`.
///
/// Nothing is written if connectors disappeared, since that usually means the page layout changed.
/// `allow_removals` accepts it.
pub fn sync(catalog_dir: &Path, allow_removals: bool) -> Result<(), ConnectUtilError> {
    let overrides: Overrides = serde_json::from_str(&std::fs::read_to_string(
        catalog_dir.join("overrides.json"),
    )?)?;

    println!("Reading Confluent Cloud connector pages...");
    let cloud = cloud_entries(&fetch_all(&cloud_urls()?)?);
    println!("Reading self-managed connector pages...");
    let oss = oss_entries(&fetch_all(&oss_urls()?)?);

    let mut outputs = Vec::new();
    for (file, mut entries, overrides) in [
        ("cloud.json", cloud, &overrides.cloud),
        ("oss.json", oss, &overrides.oss),
    ] {
        apply_overrides(&mut entries, overrides);
        let path = catalog_dir.join(file);
        let previous: Vec<CatalogEntry> = match std::fs::read_to_string(&path) {
            Ok(json) => serde_json::from_str(&json)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error.into()),
        };
        let removed = report_changes(file, &previous, &entries);
        if !removed.is_empty() && !allow_removals {
            return Err(ConnectUtilError::Validation(format!(
                "{file} would lose {}. Nothing was written. If this is right, run again with --allow-removals",
                removed.join(", ")
            )));
        }
        outputs.push((path, render(&entries)?));
    }
    for (path, json) in outputs {
        std::fs::write(&path, json)?;
        println!("Wrote {}", path.display());
    }
    Ok(())
}

/// Prints what changed and returns the connector classes that disappeared.
fn report_changes(file: &str, previous: &[CatalogEntry], current: &[CatalogEntry]) -> Vec<String> {
    let classes = |entries: &[CatalogEntry]| -> BTreeSet<String> {
        entries.iter().map(|entry| entry.class.clone()).collect()
    };
    let (before, after) = (classes(previous), classes(current));
    println!(
        "{file}: {} connectors, {} options",
        current.len(),
        current.iter().map(|e| e.options.len()).sum::<usize>()
    );
    for class in after.difference(&before) {
        println!("  added {class}");
    }
    before.difference(&after).cloned().collect()
}

// ---------------------------------------------------------------------------------------------
// Fetching

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .user_agent("connect-util-sync")
        .build()
        .into()
}

fn fetch(agent: &ureq::Agent, url: &str) -> Result<String, ConnectUtilError> {
    let mut attempt = 1;
    loop {
        let result = agent.get(url).call().and_then(|mut response| {
            response
                .body_mut()
                .with_config()
                .limit(20 << 20)
                .read_to_string()
        });
        match result {
            Ok(body) => return Ok(body),
            Err(_) if attempt < ATTEMPTS => {
                std::thread::sleep(Duration::from_secs(2u64.pow(attempt)));
                attempt += 1;
            }
            Err(error) => {
                return Err(ConnectUtilError::Unknown(format!(
                    "Failed to fetch {url}: {error}"
                )))
            }
        }
    }
}

/// Fetches every URL, a few at a time, keeping their order. Fails if any page does.
fn fetch_all(urls: &[String]) -> Result<Vec<Page>, ConnectUtilError> {
    let agent = agent();
    let next = AtomicUsize::new(0);
    let pages: Mutex<Vec<Option<Result<Page, ConnectUtilError>>>> =
        Mutex::new(urls.iter().map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..PARALLEL_REQUESTS {
            scope.spawn(|| loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(url) = urls.get(index) else { break };
                let page = fetch(&agent, url).map(|html| Page {
                    url: url.clone(),
                    html,
                });
                pages.lock().expect("no fetch thread panicked")[index] = Some(page);
            });
        }
    });
    pages
        .into_inner()
        .expect("no fetch thread panicked")
        .into_iter()
        .flatten()
        .collect()
}

fn cloud_urls() -> Result<Vec<String>, ConnectUtilError> {
    let html = fetch(&agent(), &format!("{CLOUD_BASE}overview.html"))?;
    let urls: BTreeSet<String> = Html::parse_document(&html)
        .select(&selector("a[href]"))
        .filter_map(|link| link.value().attr("href"))
        .map(|href| href.split('#').next().unwrap_or(href))
        .filter(|href| href.starts_with("cc-") && href.ends_with(".html"))
        // Private-networking guides and landing pages have no options of their own.
        .filter(|href| !href.contains("-eap-") && !href.ends_with("/index.html"))
        .map(|href| format!("{CLOUD_BASE}{href}"))
        .collect();
    non_empty(urls, "Confluent Cloud connector overview")
}

fn oss_urls() -> Result<Vec<String>, ConnectUtilError> {
    let sitemap = fetch(&agent(), &format!("{DOCS}/home/sitemap.xml"))?;
    let urls: BTreeSet<String> = sitemap
        .split("<loc>")
        .skip(1)
        .filter_map(|rest| rest.split("</loc>").next())
        .map(str::trim)
        .filter(|url| url.starts_with(OSS_BASE) && url.contains("/current/"))
        .filter(|url| url.ends_with(".html") && !url.contains("/transforms/"))
        .map(str::to_string)
        .collect();
    non_empty(urls, "documentation sitemap")
}

fn non_empty(urls: BTreeSet<String>, what: &str) -> Result<Vec<String>, ConnectUtilError> {
    if urls.is_empty() {
        return Err(ConnectUtilError::Validation(format!(
            "Found no connector pages in the {what}; its layout has probably changed"
        )));
    }
    Ok(urls.into_iter().collect())
}

// ---------------------------------------------------------------------------------------------
// Parsing

/// An option as documented, before deciding whether it is required.
#[derive(Debug, Clone)]
struct DocOption {
    option: CatalogOption,
    /// High importance, no default, and not described as conditional.
    looks_required: bool,
}

type DocOptions = BTreeMap<String, DocOption>;

fn cloud_entries(pages: &[Page]) -> Vec<CatalogEntry> {
    let mut entries = BTreeMap::new();
    for page in pages {
        let document = Html::parse_document(&page.html);
        let Some(section) = document
            .select(&selector("section#configuration-properties"))
            .next()
        else {
            continue;
        };
        let options = parse_options(section);
        let blocks = code_blocks(&document);
        // Oracle XStream is documented under two class names, so accept every one on the page.
        let classes: BTreeSet<String> = blocks.iter().flat_map(|block| classes_in(block)).collect();
        if classes.is_empty() {
            println!("  skipped {}: no connector.class in its examples", page.url);
        }
        for class in classes {
            let examples = example_configs(&blocks, &class);
            let entry = build_entry(
                class,
                title(&document),
                &page.url,
                options.clone(),
                &examples,
            );
            insert_largest(&mut entries, entry);
        }
    }
    entries.into_values().collect()
}

fn oss_entries(pages: &[Page]) -> Vec<CatalogEntry> {
    struct Parsed<'a> {
        url: &'a str,
        title: String,
        options: DocOptions,
        blocks: Vec<String>,
        classes: Vec<String>,
    }
    let parsed: Vec<Parsed> = pages
        .iter()
        .map(|page| {
            let document = Html::parse_document(&page.html);
            let text: String = document.root_element().text().collect();
            Parsed {
                url: &page.url,
                title: title(&document),
                options: parse_options(document.root_element()),
                blocks: code_blocks(&document),
                classes: classes_in(&text)
                    .into_iter()
                    .filter(|class| class.contains('.') && class.ends_with("Connector"))
                    .collect(),
            }
        })
        .collect();

    let mut entries = BTreeMap::new();
    for page in parsed.iter().filter(|p| p.options.len() >= MIN_OPTIONS) {
        let siblings: Vec<&Parsed> = parsed
            .iter()
            .filter(|other| parent(other.url) == parent(page.url))
            .collect();
        let sibling_classes: Vec<String> =
            siblings.iter().flat_map(|p| p.classes.clone()).collect();

        let classes: BTreeSet<String> = match most_common(page.classes.iter().cloned()) {
            // Some reference pages and examples disagree about the package, so accept both.
            Some(own) => sibling_classes
                .iter()
                .filter(|class| simple_name(class) == simple_name(&own))
                .cloned()
                .collect(),
            // One reference page can cover several connectors, for example one per file format.
            None => match most_common(sibling_classes.iter().cloned()) {
                Some(common) => sibling_classes
                    .iter()
                    .filter(|class| {
                        package(class) == package(&common)
                            && connector_type(class) == connector_type(&common)
                    })
                    .cloned()
                    .collect(),
                None => {
                    println!("  skipped {}: no connector class found", page.url);
                    continue;
                }
            },
        };
        for class in classes {
            let blocks: Vec<String> = siblings.iter().flat_map(|p| p.blocks.clone()).collect();
            let examples = example_configs(&blocks, &class);
            let entry = build_entry(
                class,
                page.title.clone(),
                page.url,
                page.options.clone(),
                &examples,
            );
            insert_largest(&mut entries, entry);
        }
    }
    entries.into_values().collect()
}

/// Several pages can describe the same class; the one with the most options is the reference.
fn insert_largest(entries: &mut BTreeMap<String, CatalogEntry>, entry: CatalogEntry) {
    match entries.get(&entry.class) {
        Some(existing) if existing.options.len() >= entry.options.len() => {}
        _ => {
            entries.insert(entry.class.clone(), entry);
        }
    }
}

fn build_entry(
    class: String,
    title: String,
    url: &str,
    options: DocOptions,
    examples: &[BTreeSet<String>],
) -> CatalogEntry {
    let in_every_example: BTreeSet<String> = match examples.split_first() {
        Some((first, rest)) => first
            .iter()
            .filter(|key| rest.iter().all(|example| example.contains(*key)))
            .cloned()
            .collect(),
        None => BTreeSet::new(),
    };
    let options: BTreeMap<String, CatalogOption> = options
        .into_iter()
        .map(|(name, doc)| {
            let mut option = doc.option;
            // The docs do not mark required options. If an example leaves one out, it is optional.
            option.required = doc.looks_required
                && option.field_type != "password"
                && (examples.is_empty() || in_every_example.contains(&name));
            (name, option)
        })
        .collect();
    let connector_type = connector_type(&class)
        .or_else(|| connector_type_of(&title))
        .or_else(|| connector_type_of(url))
        .unwrap_or(ConnectorType::Source);
    let (direction, opposite) = match connector_type {
        ConnectorType::Source => ("Source", "Sink"),
        ConnectorType::Sink => ("Sink", "Source"),
    };
    // A few source pages were copied from the sink page, or the reverse, title included.
    let title = match connector_type_of(&title) {
        Some(documented) if documented != connector_type => title.replace(opposite, direction),
        _ => title,
    };
    CatalogEntry {
        description: format!("{title} connector"),
        display_name: if title.is_empty() {
            format!("{} {direction}", simple_name(&class))
        } else {
            title
        },
        connector_type,
        source: url.to_string(),
        example_configs: in_every_example
            .into_iter()
            .filter(|key| options.contains_key(key))
            .collect(),
        options,
        class,
    }
}

/// Reads the `<dt>name</dt><dd>text, then a list of attributes</dd>` pairs used on every page.
fn parse_options(root: ElementRef) -> DocOptions {
    let mut options = DocOptions::new();
    for term in root.select(&selector("dl > dt")) {
        let Some(name) = term.select(&selector("code")).next().map(text) else {
            continue;
        };
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        {
            continue;
        }
        let Some(details) = term
            .next_siblings()
            .filter_map(ElementRef::wrap)
            .find(|sibling| sibling.value().name() == "dd")
        else {
            continue;
        };

        let mut attributes: BTreeMap<String, String> = BTreeMap::new();
        for item in details.select(&selector("li")) {
            if let Some((key, value)) = text(item).split_once(':') {
                attributes
                    .entry(key.trim().to_ascii_lowercase())
                    .or_insert_with(|| value.trim().to_string());
            }
        }
        let Some(field_type) = attributes.get("type") else {
            continue;
        };
        let field_type = normalize_type(field_type);
        let description = details
            .select(&selector("p"))
            .find(|p| {
                !p.ancestors()
                    .take_while(|node| node.id() != details.id())
                    .filter_map(ElementRef::wrap)
                    .any(|parent| parent.value().name() == "li")
            })
            .map(text)
            .unwrap_or_default();
        let default = attributes.get("default").map(|value| {
            value
                .trim_matches(|c| c == '“' || c == '”' || c == '"')
                .to_string()
        });
        let conditional = text(details).to_ascii_lowercase().contains("required when")
            || text(details).to_ascii_lowercase().contains("required if");
        let looks_required = attributes
            .get("importance")
            .is_some_and(|importance| importance.eq_ignore_ascii_case("high"))
            && default.is_none()
            && !conditional;
        let valid_values = if field_type == "boolean" {
            Some(vec!["true".to_string(), "false".to_string()])
        } else {
            attributes
                .get("valid values")
                .and_then(|values| enumerated_values(values))
        };
        // The first description of an option wins, as later ones are usually cross-references.
        options.entry(name).or_insert(DocOption {
            option: CatalogOption {
                field_type,
                required: false,
                // `[hidden]` stands in for the default of a password.
                default: default.filter(|value| value != "[hidden]" && value != "null"),
                valid_values,
                description: first_sentence(&description),
            },
            looks_required,
        });
    }
    options
}

/// Reduces variations such as "list of strings" and "Integer" to Kafka's own type names.
fn normalize_type(documented: &str) -> String {
    let word: String = documented
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect::<String>()
        .to_ascii_lowercase();
    match word.as_str() {
        "integer" => "int".to_string(),
        "bool" => "boolean".to_string(),
        _ => word,
    }
}

/// Parses "A, B, C". Ranges, patterns and prose are not enumerations and give `None`.
fn enumerated_values(text: &str) -> Option<Vec<String>> {
    let text = text.trim();
    let text = text
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(text);
    if text.contains('…') || text.contains("...") {
        return None;
    }
    let text = text.replace(" ,", ", ");
    let mut values: Vec<String> = Vec::new();
    for value in text.split(", ") {
        let value = value.trim_matches(|c: char| c.is_whitespace() || "“”\"`'".contains(c));
        // Long or sentence-like entries mean this is a description of the format.
        let words: Vec<&str> = value.split(' ').collect();
        let prose = value.len() > 60
            || value.ends_with('.')
            || value.contains([':', '(', '^', '*', '<', '[', '{', '}', '='])
            || words.iter().any(|word| {
                [
                    "or",
                    "any",
                    "a",
                    "an",
                    "the",
                    "of",
                    "must",
                    "valid",
                    "and",
                    "either",
                    "non-empty",
                    "string",
                ]
                .contains(&word.to_ascii_lowercase().as_str())
            }) && words.len() > 1;
        if prose {
            return None;
        }
        if !values.iter().any(|seen| seen == value) {
            values.push(value.to_string());
        }
    }
    (values.iter().filter(|value| !value.is_empty()).count() >= 2).then_some(values)
}

fn code_blocks(document: &Html) -> Vec<String> {
    document
        .select(&selector("pre"))
        .map(|block| block.text().collect())
        .collect()
}

/// Values of every `connector.class` setting, in JSON or properties syntax.
fn classes_in(text: &str) -> Vec<String> {
    text.split("connector.class")
        .skip(1)
        .filter_map(|rest| {
            let rest = rest.trim_start_matches(['"', ' ']);
            let rest = rest.strip_prefix([':', '='])?;
            let class: String = rest
                .trim_start_matches(['"', ' '])
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || "._$".contains(*c))
                .collect();
            (!class.is_empty()).then_some(class)
        })
        .collect()
}

/// The property names of each complete example for `class`. Fragments without `tasks.max` are
/// ignored, as they only show the settings being discussed.
fn example_configs(blocks: &[String], class: &str) -> Vec<BTreeSet<String>> {
    blocks
        .iter()
        .filter(|block| classes_in(block).iter().any(|found| found == class))
        .map(|block| property_names(block))
        .filter(|names| names.contains("tasks.max") && names.contains("name"))
        .collect()
}

fn property_names(block: &str) -> BTreeSet<String> {
    block
        .lines()
        .flat_map(|line| line.split(','))
        .filter_map(|part| {
            let part = part.trim().trim_start_matches(['{', ' ']);
            let name = match part.strip_prefix('"') {
                Some(rest) => {
                    let (name, rest) = rest.split_once('"')?;
                    rest.trim_start().starts_with(':').then_some(name)?
                }
                None => part.split_once('=')?.0.trim(),
            };
            (!name.is_empty() && !name.contains(' ')).then(|| name.to_string())
        })
        .collect()
}

fn title(document: &Html) -> String {
    let heading = document
        .select(&selector("h1"))
        .next()
        .map(text)
        .unwrap_or_default();
    clean_title(&heading)
}

fn clean_title(heading: &str) -> String {
    let mut title = heading.replace(['\u{f0c1}', '¶'], "");
    for prefix in [
        "Get Started with the ",
        "Configuration Reference for ",
        "Configuration Properties for ",
        "(Preview) ",
        "the ",
    ] {
        if let Some(rest) = title.strip_prefix(prefix) {
            title = rest.to_string();
        }
    }
    for noise in [
        " for Confluent Cloud",
        " for Confluent Platform",
        " in Confluent Platform",
        " Configuration Properties",
        " Configuration Options",
        " Configuration",
        " Connector",
    ] {
        title = title.replace(noise, "");
    }
    title.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn connector_type(class: &str) -> Option<ConnectorType> {
    connector_type_of(simple_name(class))
}

fn connector_type_of(text: &str) -> Option<ConnectorType> {
    let text = text.to_ascii_lowercase();
    match (text.contains("sink"), text.contains("source")) {
        (true, false) => Some(ConnectorType::Sink),
        (false, true) => Some(ConnectorType::Source),
        _ => None,
    }
}

fn simple_name(class: &str) -> &str {
    class.rsplit('.').next().unwrap_or(class)
}

fn package(class: &str) -> &str {
    class.rsplit_once('.').map_or("", |(package, _)| package)
}

fn parent(url: &str) -> &str {
    url.rsplit_once('/').map_or("", |(parent, _)| parent)
}

fn most_common(values: impl IntoIterator<Item = String>) -> Option<String> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for value in values {
        *counts.entry(value).or_default() += 1;
    }
    counts
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
        .map(|(value, _)| value)
}

fn first_sentence(text: &str) -> String {
    let end = text.find(". ").map_or(text.len(), |index| index + 1);
    text[..end].to_string()
}

fn text(element: ElementRef) -> String {
    let raw: String = element.text().collect();
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn selector(css: &str) -> Selector {
    Selector::parse(css).expect("selectors are constants")
}

// ---------------------------------------------------------------------------------------------
// Output

fn apply_overrides(entries: &mut [CatalogEntry], overrides: &BTreeMap<String, Override>) {
    for class in overrides.keys().filter(|class| *class != "*") {
        if !entries.iter().any(|entry| &entry.class == class) {
            println!("  overrides.json: no connector named {class}");
        }
    }
    for entry in entries {
        // The connector's own corrections go last, so they win over the general ones.
        for rule in [overrides.get("*"), overrides.get(&entry.class)]
            .into_iter()
            .flatten()
        {
            for (names, required) in [(&rule.not_required, false), (&rule.required, true)] {
                for name in names {
                    if let Some(option) = entry.options.get_mut(name) {
                        option.required = required;
                    }
                }
            }
            for (name, values) in &rule.valid_values {
                if let Some(option) = entry.options.get_mut(name) {
                    option.valid_values = (!values.is_empty()).then(|| values.clone());
                }
            }
        }
    }
}

/// Formats the catalog with one option per line, so that diffs show exactly what changed.
fn render(entries: &[CatalogEntry]) -> Result<String, ConnectUtilError> {
    let mut out = String::from("[\n");
    for (index, entry) in entries.iter().enumerate() {
        out.push_str("  {\n");
        for (key, value) in [
            ("class", serde_json::to_string(&entry.class)?),
            ("display_name", serde_json::to_string(&entry.display_name)?),
            (
                "connector_type",
                serde_json::to_string(&entry.connector_type)?,
            ),
            ("description", serde_json::to_string(&entry.description)?),
            ("source", serde_json::to_string(&entry.source)?),
            (
                "example_configs",
                serde_json::to_string(&entry.example_configs)?,
            ),
        ] {
            out.push_str(&format!("    \"{key}\": {value},\n"));
        }
        out.push_str("    \"options\": {\n");
        for (position, (name, option)) in entry.options.iter().enumerate() {
            let comma = if position + 1 < entry.options.len() {
                ","
            } else {
                ""
            };
            out.push_str(&format!(
                "      {}: {}{comma}\n",
                serde_json::to_string(name)?,
                serde_json::to_string(option)?
            ));
        }
        let comma = if index + 1 < entries.len() { "," } else { "" };
        out.push_str(&format!("    }}\n  }}{comma}\n"));
    }
    out.push_str("]\n");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLOUD_PAGE: &str = r##"
<h1>Get Started with the Acme Sink Connector for Confluent Cloud<a>¶</a></h1>
<pre>{ "name": "x", "connector.class": "AcmeSink", "topics": "a", "acme.host": "h",
  "acme.password": "p", "tasks.max": "1" }</pre>
<pre>{ "connector.class": "AcmeSink", "acme.mode": "FAST" }</pre>
<dl><dt><code>outside.section</code></dt><dd><ul><li><p>Type: string</p></li></ul></dd></dl>
<section id="configuration-properties"><dl>
<dt><code><span>acme.host</span></code></dt><dd><p>The host. More text.</p>
  <ul><li><p>Type: string</p></li><li><p>Importance: high</p></li></ul></dd>
<dt><code>acme.port</code></dt><dd><p>The port.</p>
  <ul><li><p>Type: Integer</p></li><li><p>Valid Values: [1,…,65535]</p></li><li><p>Importance: high</p></li></ul></dd>
<dt><code>acme.mode</code></dt><dd><p>The mode.</p>
  <ul><li><p>Type: string</p></li><li><p>Default: SAFE</p></li><li><p>Valid Values: FAST, SAFE</p></li><li><p>Importance: high</p></li></ul></dd>
<dt><code>acme.password</code></dt><dd><p>Secret.</p>
  <ul><li><p>Type: password</p></li><li><p>Default: [hidden]</p></li><li><p>Importance: high</p></li></ul></dd>
<dt><code>acme.tls</code></dt><dd><p>TLS.</p>
  <ul><li><p>Type: boolean</p></li><li><p>Default: false</p></li><li><p>Importance: low</p></li></ul></dd>
</dl></section>"##;

    fn page(url: &str, html: &str) -> Page {
        Page {
            url: url.to_string(),
            html: html.to_string(),
        }
    }

    #[test]
    fn parses_cloud_page() {
        let entries = cloud_entries(&[page("https://x/cc-acme-sink.html", CLOUD_PAGE)]);
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.class, "AcmeSink");
        assert_eq!(entry.display_name, "Acme Sink");
        assert_eq!(entry.connector_type, ConnectorType::Sink);
        assert_eq!(entry.options.len(), 5);
        assert_eq!(entry.example_configs, ["acme.host", "acme.password"]);

        let host = &entry.options["acme.host"];
        assert!(host.required);
        assert_eq!(host.description, "The host.");
        // High importance without a default, but the full example leaves it out.
        let port = &entry.options["acme.port"];
        assert!(!port.required);
        assert_eq!(port.field_type, "int");
        assert_eq!(port.valid_values, None);
        let mode = &entry.options["acme.mode"];
        assert!(!mode.required);
        assert_eq!(mode.default.as_deref(), Some("SAFE"));
        assert_eq!(mode.valid_values.as_ref().unwrap(), &["FAST", "SAFE"]);
        assert_eq!(entry.options["acme.password"].default, None);
        assert_eq!(
            entry.options["acme.tls"].valid_values.as_ref().unwrap(),
            &["true", "false"]
        );
    }

    #[test]
    fn finds_oss_class_on_sibling_page_and_corrects_copied_title() {
        let options: String = (0..MIN_OPTIONS)
            .map(|i| format!("<dt><code>o{i}</code></dt><dd><ul><li>Type: string</li></ul></dd>"))
            .collect();
        let entries = oss_entries(&[
            page(
                "https://x/acme/current/config.html",
                &format!("<h1>Configuration Reference for Acme Sink Connector for Confluent Platform</h1><dl>{options}</dl>"),
            ),
            page(
                "https://x/acme/current/overview.html",
                "<pre>connector.class=com.acme.AcmeSourceConnector</pre>",
            ),
            page(
                "https://x/other/current/overview.html",
                "<pre>connector.class=com.other.OtherSinkConnector</pre>",
            ),
        ]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].class, "com.acme.AcmeSourceConnector");
        assert_eq!(entries[0].display_name, "Acme Source");
        assert_eq!(entries[0].connector_type, ConnectorType::Source);
    }

    #[test]
    fn recognizes_enumerations_only() {
        assert_eq!(enumerated_values("[a, b]").unwrap(), ["a", "b"]);
        assert_eq!(enumerated_values("a, b ,c").unwrap(), ["a", "b", "c"]);
        assert_eq!(
            enumerated_values("compact, compact,delete, delete").unwrap(),
            ["compact", "compact,delete", "delete"]
        );
        assert_eq!(
            enumerated_values("AVRO - bzip2, JSON - gzip")
                .unwrap()
                .len(),
            2
        );
        for text in [
            "[1,…,10]",
            "Must match the regex ^a, b$",
            "ValidPort{start=1, end=2}",
            "A string at most 64 characters long",
            "single",
        ] {
            assert_eq!(enumerated_values(text), None, "{text}");
        }
    }

    #[test]
    fn reads_property_names_from_json_and_properties() {
        let expected: BTreeSet<String> = ["a.b", "c"].map(String::from).into();
        assert_eq!(property_names(r#"{ "a.b" : "x=y", "c": 1 }"#), expected);
        assert_eq!(property_names("a.b=1\nc = 2"), expected);
    }

    #[test]
    fn overrides_win_and_render_round_trips() {
        let mut entries = cloud_entries(&[page("https://x/cc-acme-sink.html", CLOUD_PAGE)]);
        let overrides: BTreeMap<String, Override> = serde_json::from_str(
            r#"{"*": {"not_required": ["acme.host", "acme.port"]},
                "AcmeSink": {"required": ["acme.port"], "valid_values": {"acme.mode": []}}}"#,
        )
        .unwrap();
        apply_overrides(&mut entries, &overrides);

        let parsed: Vec<CatalogEntry> = serde_json::from_str(&render(&entries).unwrap()).unwrap();
        assert!(!parsed[0].options["acme.host"].required);
        assert!(parsed[0].options["acme.port"].required);
        assert_eq!(parsed[0].options["acme.mode"].valid_values, None);
        assert_eq!(parsed[0].options.len(), entries[0].options.len());
    }

    #[test]
    fn reports_removed_connectors() {
        let entries = cloud_entries(&[page("https://x/cc-acme-sink.html", CLOUD_PAGE)]);
        assert!(report_changes("test", &entries, &entries).is_empty());
        assert_eq!(report_changes("test", &entries, &[]), ["AcmeSink"]);
    }
}
