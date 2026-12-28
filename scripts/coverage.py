#!/usr/bin/env python3
"""Compares the events and the actions that Asterisk documents with the types of this crate.

    git clone --depth 1 --branch 22 https://github.com/asterisk/asterisk.git

    scripts/coverage.py list asterisk                which ones have no type
    scripts/coverage.py headers asterisk             the headers of an event that its type leaves out
    scripts/coverage.py diff asterisk-20 asterisk    what changed between two versions
    scripts/coverage.py skeleton asterisk Hangup     the start of a type

It reads the documentation inside of the source of Asterisk, which has another license: only
the names go to the output. The documentation can be wrong, and does not say the type of a
header nor when it is missing. Read the C source for that.
"""

import argparse
import re
import sys
import xml.etree.ElementTree as ElementTree
from dataclasses import dataclass, field
from fnmatch import fnmatchcase
from pathlib import Path

CRATE = Path(__file__).resolve().parent.parent
INCLUDE = "{http://www.w3.org/2001/XInclude}include"
BLOCK = re.compile(r"/\*\*\* DOCUMENTATION\b(.*?)\*\*\*/", re.DOTALL)


@dataclass
class Documented:
    """What the documentation says that an event has. The snapshots are their prefixes."""

    headers: list = field(default_factory=list)
    channels: list = field(default_factory=list)
    bridges: list = field(default_factory=list)

    def names(self):
        channels = [f"the channel '{prefix}'" for prefix in self.channels]
        bridges = [f"the bridge '{prefix}'" for prefix in self.bridges]
        return self.headers + channels + bridges


def roots(folder):
    """The documentation of each file."""
    for path in sorted(folder.rglob("*.[cx]*")):
        if path.suffix not in (".c", ".xml"):
            continue
        text = path.read_text(encoding="utf-8", errors="replace")
        if "<manager" not in text:
            continue
        blocks = [text]
        if path.suffix == ".c":
            blocks = [f'<docs xmlns:xi="http://www.w3.org/2001/XInclude">{block}</docs>' for block in BLOCK.findall(text)]
        for block in blocks:
            try:
                yield ElementTree.fromstring(block)
            except ElementTree.ParseError as error:
                sys.exit(f"{path}: {error}")


def documented(folder):
    """The events, by name, and the names of the actions."""
    syntaxes, actions = {}, set()
    for root in roots(folder):
        actions.update(action.get("name") for action in root.iter("manager"))
        for event in root.iter("managerEvent"):
            syntaxes.setdefault(event.get("name"), []).extend(event.iter("syntax"))
    if not syntaxes:
        sys.exit(f"{folder}: no documentation of Asterisk")

    def headers(name, wanted=None, seen=()):
        for item in items(name):
            if item.tag == "parameter" and wanted in (None, item.get("name")):
                yield item.get("name")
            elif item.tag == INCLUDE:
                found = re.search(r"managerEvent\[@name='(\w+)'\].*/parameter(?:\[@name='([\w-]+)'\])?\)", item.get("xpointer"))
                if found and found[1] not in seen:
                    for header in headers(found[1], found[2], (*seen, name)):
                        if wanted in (None, header):
                            yield header

    def items(name):
        return [item for syntax in syntaxes.get(name, []) for item in syntax]

    def prefixes(name, tag):
        return unique(item.get("prefix", "") for item in items(name) if item.tag == tag)

    events = {
        name: Documented(unique(headers(name)), prefixes(name, "channel_snapshot"), prefixes(name, "bridge_snapshot"))
        for name in syntaxes
    }
    return events, actions


def unique(items):
    return list(dict.fromkeys(items))


def typed(crate):
    """The code that reads each event with a type, and the names of the actions with one."""
    source = "\n".join(path.read_text(encoding="utf-8") for path in sorted((crate / "src/events").glob("*.rs")))
    arms = re.findall(r'^            "([A-Z]\w+)" => (.*?)(?=^            ["_]|^        \};)', source, re.DOTALL | re.MULTILINE)
    blocks = re.findall(r"^impl (\w+) \{\n(.*?)^\}", source, re.DOTALL | re.MULTILINE)
    helpers = re.findall(r"^fn (\w+)\(message: &AmiMessage.*?^\}", source, re.DOTALL | re.MULTILINE)
    helpers = {name: re.search(rf"^fn {name}\(.*?^\}}", source, re.DOTALL | re.MULTILINE)[0] for name in helpers}
    events = {}
    for name, code in arms:
        types = set(re.findall(r"(\w+)::parse", code)) - {"Channel", "Bridge"}
        code += "".join(block for type_name, block in blocks if type_name in types)
        called = re.findall(r"\b(\w+)\(message", code)
        events[name] = code + "".join(helpers[helper] for helper in unique(called) if helper in helpers)
    actions = set()
    for path in (crate / "src/actions").glob("*.rs"):
        for block in re.findall(r"^action! \{\n(.*?)^\}", path.read_text(encoding="utf-8"), re.DOTALL | re.MULTILINE):
            found = re.search(r'^    (\w+)(?: = "(\w+)")?$', block, re.MULTILINE)
            actions.add(found[2] or found[1])
    return events, actions


def left_out(crate):
    """Kind, name or pattern, and reason."""
    path = crate / "scripts/left_out.txt"
    entries = []
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        found = re.fullmatch(r"(event|action) (\S+): (.+)", line)
        if not found:
            sys.exit(f"{path.name}: '{line}' is not like 'event Name: reason'")
        entries.append(found.groups())
    return entries


def list_missing(crate, folder):
    entries, is_valid, undocumented = left_out(crate), True, set()
    for kind, all_names, known in zip(("event", "action"), documented(folder), typed(crate)):
        patterns = [pattern for entry_kind, pattern, _ in entries if entry_kind == kind]
        # The documentation does not always write a name as the server does.
        known = {name.lower(): name for name in known}
        rest = {name for name in all_names if name.lower() not in known}
        ignored = {name for name in rest if any(fnmatchcase(name, pattern) for pattern in patterns)}
        missing = sorted(rest - ignored)
        with_type = len(all_names) - len(rest)
        print(f"{kind}s: {with_type} of {len(all_names)} have a type, {len(ignored)} left out, {len(missing)} missing")
        for name in missing:
            print(f"  {name}")
        documented_names = {name.lower() for name in all_names}
        undocumented |= {name for lower, name in known.items() if lower not in documented_names}
        for pattern in patterns:
            if pattern.lower() in known:
                print(f"left_out.txt: '{kind} {pattern}' has a type")
                is_valid = False
            elif not any(fnmatchcase(name, pattern) for name in all_names):
                # Another version may have it.
                print(f"left_out.txt: '{kind} {pattern}' is not in this version")
    if undocumented:
        print(f"types without documentation: {', '.join(sorted(undocumented))}")
    return 0 if is_valid else 1


def list_headers(crate, folder):
    events, _ = documented(folder)
    for name, code in sorted(typed(crate)[0].items()):
        if name not in events:
            continue
        event = events[name]
        texts = {text.lower() for text in re.findall(r'"([\w-]*)"', code)}
        channels = {prefix.lower() for prefix in re.findall(r'[Cc]hannel(?:::parse)?\((?:message, )?"(\w*)"\)', code)}
        bridges = {prefix.lower() for prefix in re.findall(r'[Bb]ridge(?:::parse)?\((?:message, )?"(\w*)"\)', code)}
        rest = Documented(
            [header for header in event.headers if header.lower() not in texts],
            [prefix for prefix in event.channels if prefix.lower() not in channels],
            [prefix for prefix in event.bridges if prefix.lower() not in bridges],
        )
        if rest.names():
            print(f"{name}: {', '.join(rest.names())}")
    return 0


def compare(old, new):
    (old_events, old_actions), (new_events, new_actions) = documented(old), documented(new)
    for kind, before, after in (("event", old_events, new_events), ("action", old_actions, new_actions)):
        for name in sorted(set(after) - set(before)):
            print(f"+ {kind} {name}")
        for name in sorted(set(before) - set(after)):
            print(f"- {kind} {name}")
    for name in sorted(set(old_events) & set(new_events)):
        before, after = old_events[name].names(), new_events[name].names()
        changes = [f"+ {item}" for item in after if item not in before]
        changes += [f"- {item}" for item in before if item not in after]
        if changes:
            print(f"event {name}: {', '.join(changes)}")
    return 0


def snake(name):
    words = re.sub(r"(?<=[a-z0-9])(?=[A-Z])|-", "_", name)
    return words.lower()


def skeleton(folder, name):
    events, _ = documented(folder)
    if name not in events:
        sys.exit(f"the event '{name}' is not documented")
    event = events[name]
    fields = []
    for kind, prefixes in (("Channel", event.channels), ("Bridge", event.bridges)):
        for prefix in prefixes:
            needed = not prefix and kind == "Channel"
            field_name = snake(prefix + kind)
            type_name = kind if needed else f"Option<{kind}>"
            fields.append((field_name, type_name, f'{kind}::parse(message, "{prefix}"){"?" if needed else ""}'))
    for header in event.headers:
        fields.append((snake(header), "Option<String>", f'text(message, "{header}")'))
    print(f"/// See [`Event::{name}`](super::Event::{name}).")
    print("#[derive(Debug, Clone, PartialEq, Eq)]\n#[non_exhaustive]")
    print(f"pub struct {name} {{")
    for field_name, type_name, _ in fields:
        print(f"    /// TODO: the unit, and when it is missing.\n    pub {field_name}: {type_name},")
    print(f"}}\n\nimpl {name} {{\n    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {{\n        Some(Self {{")
    for field_name, _, value in fields:
        print(f"            {field_name}: {value},")
    print("        })\n    }\n}")
    return 0


def main(args, crate=CRATE):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("list", "headers", "diff", "skeleton"):
        command = commands.add_parser(name)
        command.add_argument("asterisk", type=Path, help="the folder of the source of Asterisk")
        if name == "diff":
            command.add_argument("new", type=Path, help="the folder of another version")
        if name == "skeleton":
            command.add_argument("event")
    options = parser.parse_args(args)
    if options.command == "list":
        return list_missing(crate, options.asterisk)
    if options.command == "headers":
        return list_headers(crate, options.asterisk)
    if options.command == "diff":
        return compare(options.asterisk, options.new)
    return skeleton(options.asterisk, options.event)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
