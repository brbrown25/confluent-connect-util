#!/usr/bin/env python3
"""Builds the documentation site.

Usage: scripts/build-docs.py <connect-util binary>

Copies docs/ to target/docs, adds pages generated from the binary and the connector catalog, and runs
mdbook there.
"""

import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "target" / "docs"
PLATFORMS = [
    ("cloud", "Confluent Cloud"),
    ("oss", "Self-Managed"),
]


def main():
    binary = Path(sys.argv[1]).resolve()
    shutil.rmtree(OUT, ignore_errors=True)
    shutil.copytree(ROOT / "docs", OUT)
    pages = OUT / "src"

    (pages / "commands.md").write_text(commands(binary), encoding="utf-8")
    summary = pages / "SUMMARY.md"
    text = summary.read_text(encoding="utf-8")
    marker = "<!-- connectors -->"
    if marker not in text:
        sys.exit(f"SUMMARY.md has no {marker}")
    summary.write_text(text.replace(marker, connectors(pages)), encoding="utf-8")

    subprocess.run(["mdbook", "build", str(OUT)], check=True)


def commands(binary):
    def help_for(*command):
        args = [str(binary), *command, "--help"]
        return subprocess.run(args, check=True, capture_output=True, text=True, encoding="utf-8").stdout

    overview = help_for()
    names = re.findall(r"^  ([a-z][a-z-]*)  ", overview.split("Commands:")[1].split("Options:")[0], re.M)
    names = [name for name in names if name not in ("help", "sync")]
    if "validate" not in names:
        sys.exit("Could not read the commands from --help")
    parts = ["# Commands\n", f"```text\n{overview}```\n"]
    for name in names:
        parts.append(f"## {name}\n\n```text\n{help_for(name)}```\n")
    return "\n".join(parts)


def connectors(pages):
    """Writes a page for each connector and returns their entries for SUMMARY.md."""
    folder = pages / "connectors"
    folder.mkdir()
    index = ["# Connectors\n", "The connectors in the built-in catalog, from the Confluent documentation.\n"]
    summary = ["- [Connectors](connectors/index.md)"]
    for platform, title in PLATFORMS:
        catalog = json.loads(
            (ROOT / f"src/connectors/catalog/{platform}.json").read_text(encoding="utf-8")
        )
        index += [f"## {title}\n", "| Connector | Type | Class |", "| --- | --- | --- |"]
        overview = [f"# {title} Connectors\n", f"{len(catalog)} connectors. See [all](index.md)."]
        (folder / f"{platform}.md").write_text("\n".join(overview) + "\n", encoding="utf-8")
        summary.append(f"  - [{title}](connectors/{platform}.md)")
        for entry in sorted(catalog, key=lambda entry: (entry["display_name"].lower(), entry["class"])):
            name = re.sub(r"[^A-Za-z0-9_-]", "-", entry["class"])
            file = f"{platform}-{name}.md"
            (folder / file).write_text(connector(entry, platform), encoding="utf-8")
            shown = escape(entry["display_name"])
            index.append(f"| [{shown}]({file}) | {entry['connector_type']} | `{entry['class']}` |")
            summary.append(f"    - [{shown}](connectors/{file})")
        index.append("")
    (folder / "index.md").write_text("\n".join(index) + "\n", encoding="utf-8")
    return "\n".join(summary)


def connector(entry, platform):
    flag = " --platform oss" if platform == "oss" else ""
    lines = [
        f"# {escape(entry['display_name'])}\n",
        f"- Class: `{entry['class']}`",
        f"- Type: {entry['connector_type']}",
        f"- [Confluent documentation]({entry['source']})\n",
        f"```bash\nconnect-util generate{flag} --name my-connector --connector {entry['class']}\n```\n",
    ]
    options = entry["options"].items()
    for title, required in [("Required Options", True), ("Other Options", False)]:
        rows = [
            f"| `{name}`<br>{option['type']} | {details(option)} |"
            for name, option in options
            if option.get("required", False) == required
        ]
        if rows:
            lines += [f"## {title}\n", "| Option | Description |", "| --- | --- |"]
            lines += rows + [""]
    return "\n".join(lines) + "\n"


def details(option):
    text = escape(option.get("description", ""))
    if option.get("default"):
        text += f"<br>Default: {code(option['default'])}"
    values = option.get("valid_values")
    if values and option["type"] != "boolean":
        text += "<br>Valid values: " + ", ".join(code(value) for value in values)
    return text.strip().removeprefix("<br>")


def code(value):
    if value in (None, ""):
        return ""
    # A pipe ends a table cell even inside code, and code spans cannot contain their own delimiter.
    text = " ".join(value.split()).replace("|", "\\|")
    return f"`` {text} ``" if "`" in text else f"`{text}`"


def escape(text):
    """The catalog holds plain text, so nothing in it may become Markdown or HTML."""
    text = " ".join(text.split())
    text = text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
    return re.sub(r"([\\`*_{}\[\]|~$#])", r"\\\1", text)


if __name__ == "__main__":
    main()
