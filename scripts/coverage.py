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
# The parameters of another event, action or application: every one, one, or the ones with a text in the name.
POINTER = re.compile(
    r"""xpointer\(/?docs/(?P<kind>managerEvent|manager|application)\[@name=['"](?P<name>[\w-]+)['"]\](?:/managerEventInstance)?/syntax
    /parameter(?:\[@name=['"](?P<exact>[^'"]+)['"]\]|\[contains\(@name,\s*['"](?P<part>[^'"]+)['"]\)\])?\)""",
    re.VERBOSE,
)
# The words of Rust that a field cannot be.
KEYWORDS = set(
    "as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut "
    "pub ref return self static struct super trait true type unsafe use where while yield".split()
)


@dataclass
class Documented:
    """What the documentation says that an event or an action has. The snapshots are their prefixes."""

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
    """The events and the actions, by name."""
    # By kind and name, because an event and an action can have the same one.
    syntaxes = {"managerEvent": {}, "manager": {}, "application": {}}
    for root in roots(folder):
        for kind, names in syntaxes.items():
            for item in root.iter(kind):
                names.setdefault(item.get("name"), []).extend(child for syntax in item.iter("syntax") for child in syntax)
    if not syntaxes["managerEvent"]:
        sys.exit(f"{folder}: no documentation of Asterisk")

    def headers(kind, name, seen=()):
        for item in syntaxes[kind].get(name, []):
            if item.tag == "parameter":
                yield item.get("name")
            elif item.tag == INCLUDE and (kind, name) not in seen:
                pointer = item.get("xpointer")
                found = POINTER.fullmatch(pointer)
                if not found or found["name"] not in syntaxes[found["kind"]]:
                    print(f"{name}: cannot read {pointer}", file=sys.stderr)
                    continue
                for header in headers(found["kind"], found["name"], (*seen, (kind, name))):
                    if found["exact"] in (None, header) and (found["part"] or "") in header:
                        yield header

    def described(kind, name):
        def prefixes(tag):
            return unique(item.get("prefix", "") for item in syntaxes[kind][name] if item.tag == tag)

        return Documented(unique(headers(kind, name)), prefixes("channel_snapshot"), prefixes("bridge_snapshot"))

    return tuple({name: described(kind, name) for name in syntaxes[kind]} for kind in ("managerEvent", "manager"))


def unique(items):
    return list(dict.fromkeys(items))


def typed(crate):
    """The code that reads each event with a type, and the names of the actions with one.

    It is found by the layout that rustfmt gives: the arms of the `match` in `Event::parse`, the
    `impl` of the types that they name, and the functions `fn name(message: &AmiMessage, ...)`
    that these call, but not the ones that those call. A header is read if its name is there.
    """
    flags = re.DOTALL | re.MULTILINE
    source = "\n".join(path.read_text(encoding="utf-8") for path in sorted((crate / "src/events").glob("*.rs")))
    arms = re.findall(r'^            "([A-Z]\w+)" => (.*?)(?=^            ["_]|^        \};)', source, flags)
    blocks = re.findall(r"^impl (\w+) \{\n(.*?)^\}", source, flags)
    functions = {found[1]: found[0] for found in re.finditer(r"^fn (\w+)\(message: &AmiMessage.*?^\}", source, flags)}
    events = {}
    for name, code in arms:
        types = set(re.findall(r"(\w+)::parse", code)) - {"Channel", "Bridge"}
        code += "".join(block for type_name, block in blocks if type_name in types)
        called = unique(re.findall(r"\b(\w+)\(message", code))
        events[name] = code + "".join(functions.get(function, "") for function in called)
    actions = set()
    for path in (crate / "src/actions").glob("*.rs"):
        for block in re.findall(r"^action! \{\n(.*?)^\}", path.read_text(encoding="utf-8"), flags):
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
    # The documentation does not always write a name as the server does.
    types = {name.lower(): code for name, code in typed(crate)[0].items()}
    for name, event in sorted(documented(folder)[0].items()):
        code = types.get(name.lower())
        if code is None:
            continue

        def prefixes(kind):
            return re.findall(rf'{kind}(?:::parse)?\((?:message, )?"(\w*)"\)', code, re.IGNORECASE)

        read = Documented(re.findall(r'"([\w-]*)"', code), prefixes("channel"), prefixes("bridge"))
        read = {item.lower() for item in read.names()}
        rest = [item for item in event.names() if item.lower() not in read]
        if rest:
            print(f"{name}: {', '.join(rest)}")
    return 0


def compare(old, new):
    for kind, before, after in zip(("event", "action"), documented(old), documented(new)):
        for name in sorted(set(after) - set(before)):
            print(f"+ {kind} {name}")
        for name in sorted(set(before) - set(after)):
            print(f"- {kind} {name}")
        for name in sorted(set(before) & set(after)):
            old_names, new_names = before[name].names(), after[name].names()
            changes = [f"+ {item}" for item in new_names if item not in old_names]
            changes += [f"- {item}" for item in old_names if item not in new_names]
            if changes:
                print(f"{kind} {name}: {', '.join(changes)}")
    return 0


def field_of(name):
    """A name that a field can have."""
    name = re.sub(r"(?<=[a-z0-9])(?=[A-Z])|-", "_", name).lower()
    if name[0].isdigit():
        return f"_{name}"
    return f"{name}_" if name in KEYWORDS else name


def skeleton(folder, wanted):
    events = documented(folder)[0]
    name = next((name for name in events if name.lower() == wanted.lower()), None)
    if name is None:
        sys.exit(f"the event '{wanted}' is not documented")
    event, type_name = events[name], name.replace("-", "")
    fields = []
    for kind, prefixes in (("Channel", event.channels), ("Bridge", event.bridges)):
        for prefix in prefixes:
            value = f'{kind}::parse(message, "{prefix}")'
            if kind == "Channel" and not prefix:
                fields.append(("channel", kind, f"{value}?"))
            else:
                fields.append((field_of(prefix + kind), f"Option<{kind}>", value))
    numbered = [header for header in event.headers if re.search(r"[a-z]X[A-Z]", header)]
    for header in event.headers:
        if header not in numbered:
            fields.append((field_of(header), "Option<String>", f'text(message, "{header}")'))
    for header in numbered:
        print(f"// TODO: `{header}` has a number instead of the X.")
    print(f"/// See [`Event::{type_name}`](super::Event::{type_name}).")
    print("#[derive(Debug, Clone, PartialEq, Eq)]\n#[non_exhaustive]")
    print(f"pub struct {type_name} {{")
    for field_name, field_type, _ in fields:
        print(f"    /// TODO: the unit, and when it is missing.\n    pub {field_name}: {field_type},")
    print(f"}}\n\nimpl {type_name} {{")
    print("    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {\n        Some(Self {")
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
