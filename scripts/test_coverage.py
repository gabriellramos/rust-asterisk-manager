"""Tests of coverage.py, with a small tree instead of the source of Asterisk."""

import contextlib
import io
import tempfile
import unittest
from pathlib import Path

import coverage

CHANNELS = """
/*** DOCUMENTATION
    <managerEvent language="en_US" name="Known">
        <managerEventInstance class="EVENT_FLAG_CALL"><syntax>
            <channel_snapshot/>
            <channel_snapshot prefix="Dest"/>
            <bridge_snapshot prefix="From"/>
            <parameter name="Queue"><para>Text of the documentation.</para></parameter>
            <parameter name="Extra-Text"/>
        </syntax></managerEventInstance>
    </managerEvent>
    <managerEvent language="en_US" name="Included">
        <managerEventInstance class="EVENT_FLAG_CALL"><syntax>
            <bridge_snapshot prefix="To"/>
            <xi:include xpointer="xpointer(/docs/managerEvent[@name='Known']/managerEventInstance/syntax/parameter[@name='Queue'])" />
            <xi:include xpointer="xpointer(/docs/managerEvent[@name='Again']/managerEventInstance/syntax/parameter)" />
        </syntax></managerEventInstance>
    </managerEvent>
    <manager name="Hangup" language="en_US"><syntax/></manager>
 ***/
"""
MORE = """<?xml version="1.0"?>
<!DOCTYPE docs SYSTEM "appdocsxml.dtd">
<docs xmlns:xi="http://www.w3.org/2001/XInclude">
    <managerEvent name="Again"><managerEventInstance><syntax>
        <parameter name="Loops"/>
    </syntax></managerEventInstance></managerEvent>
    <managerEvent name="Odd-1"><managerEventInstance><syntax>
        <channel_snapshot/>
        <parameter name="Type"/>
        <parameter name="100Rel"/>
        <parameter name="ReportXLoss"/>
        <xi:include xpointer="xpointer(/docs/manager[@name='Odd']/syntax/parameter[@name='ActionID'])" />
    </syntax></managerEventInstance></managerEvent>
    <managerEvent name="Odd-2"><managerEventInstance><syntax>
        <xi:include xpointer="xpointer(/docs/managerEvent[@name='Odd-1']/managerEventInstance/syntax/parameter[contains(@name, 'ReportX')])" />
        <xi:include xpointer="xpointer(docs/application[@name='Dial']/syntax/parameter[@name='Url'])" />
        <xi:include xpointer="xpointer(/docs/something[@name='Else'])" />
    </syntax></managerEventInstance></managerEvent>
    <application name="Dial"><syntax><parameter name="Url"/></syntax></application>
    <manager name="Odd"><syntax><parameter name="ActionID"/><parameter name="Old"/></syntax></manager>
    <manager name="ListComplete"/>
</docs>
"""
EVENTS = """
    fn parse(message: &AmiMessage) -> Option<Self> {
        let event = match message.name() {
            "Known" => Self::Known(Box::new(Thing::parse(message)?)),
            "Mine" => Self::Mine(Mine {
                queue: text("Queue")?,
            }),
        };
    }
impl Thing {
    fn parse(message: &AmiMessage) -> Option<Self> {
        Some(Self { channel: Channel::parse(message, "")?, queue: queue_of(message), other: x(message, "0") })
    }
}
fn queue_of(message: &AmiMessage) -> Option<String> {
    text(message, "Queue")
}
fn state(text: &str) -> u32 {
        match text {
            "0" => 1,
            _ => 2,
        }
}
"""
ACTIONS = """
action! {
    /// Ends a call.
    Hangup
}
action! {
    /// Another name.
    Show = "Command"
}
"""


class Coverage(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.server = self.write("server/main/a.c", CHANNELS).parent.parent
        self.write("server/res/b.xml", MORE)
        # A file without documentation of the manager, and one that is not XML.
        self.write("server/res/c.xml", "<docs><application name='Dial'/></docs>")
        self.write("server/res/d.xml", "<menu")
        self.crate = self.write("crate/src/events/mod.rs", EVENTS).parents[2]
        self.write("crate/src/actions/mod.rs", ACTIONS)
        self.write("crate/scripts/left_out.txt", "# Why.\nevent Again: too odd\naction *Complete: an end\n")

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def run_main(self, *args):
        output = io.StringIO()
        with contextlib.redirect_stdout(output), contextlib.redirect_stderr(io.StringIO()):
            code = coverage.main([str(arg) for arg in args], self.crate)
        return code, output.getvalue()

    def test_documentation_has_the_headers_that_others_have(self):
        events, actions = coverage.documented(self.server)
        self.assertEqual(sorted(events), ["Again", "Included", "Known", "Odd-1", "Odd-2"])
        self.assertEqual(sorted(actions), ["Hangup", "ListComplete", "Odd"])
        self.assertEqual(events["Included"].headers, ["Queue", "Loops"])
        self.assertEqual(events["Included"].bridges, ["To"])
        self.assertEqual(events["Known"].channels, ["", "Dest"])

    def test_every_kind_of_inclusion_is_read(self):
        errors = io.StringIO()
        with contextlib.redirect_stderr(errors):
            events, _ = coverage.documented(self.server)
        self.assertEqual(events["Odd-1"].headers, ["Type", "100Rel", "ReportXLoss", "ActionID"])
        self.assertEqual(events["Odd-2"].headers, ["ReportXLoss", "Url"])
        self.assertIn("Odd-2: cannot read xpointer(/docs/something", errors.getvalue())

    def test_list_tells_what_has_no_type(self):
        code, output = self.run_main("list", self.server)
        self.assertEqual(code, 0)
        self.assertIn("events: 1 of 5 have a type, 1 left out, 3 missing\n  Included\n", output)
        self.assertIn("actions: 1 of 3 have a type, 1 left out, 1 missing\n  Odd\n", output)
        # The server sends it, but does not document it.
        self.assertIn("types without documentation: Command, Mine", output)

    def test_headers_without_a_field_are_told(self):
        _, output = self.run_main("headers", self.server)
        self.assertEqual(output, "Known: Extra-Text, the channel 'Dest', the bridge 'From'\n")

    def test_names_are_the_same_in_any_case(self):
        # The documentation says `NewExten`, and the server `Newexten`.
        self.write("server/main/a.c", CHANNELS.replace('name="Known"', 'name="KNOWN"'))
        _, output = self.run_main("list", self.server)
        self.assertIn("events: 1 of 5 have a type", output)
        self.assertNotIn("KNOWN", output)
        self.assertIn("KNOWN: Extra-Text", self.run_main("headers", self.server)[1])
        self.assertIn("pub struct KNOWN", self.run_main("skeleton", self.server, "Known")[1])

    def test_entry_of_the_list_that_is_not_needed_is_an_error(self):
        self.write("crate/scripts/left_out.txt", "event Known: it has a type\nevent Gone: x\n")
        code, output = self.run_main("list", self.server)
        self.assertEqual(code, 1)
        self.assertIn("left_out.txt: 'event Known' has a type", output)
        self.assertIn("left_out.txt: 'event Gone' is not in this version", output)
        self.write("crate/scripts/left_out.txt", "event Gone: x\n")
        self.assertEqual(self.run_main("list", self.server)[0], 0)
        self.write("crate/scripts/left_out.txt", "event Again\n")
        with self.assertRaises(SystemExit):
            self.run_main("list", self.server)

    def test_versions_are_compared(self):
        new = self.write("new/main/a.c", CHANNELS.replace("Extra-Text", "Newer")).parent.parent
        self.write("new/res/b.xml", MORE.replace('manager name="Odd"', 'manager name="Odder"').replace("Loops", "Turns"))
        _, output = self.run_main("diff", self.server, new)
        expected = (
            "event Known: + Newer, - Extra-Text\nevent Again: + Turns, - Loops\n"
            "event Included: + Turns, - Loops\n+ action Odder\n- action Odd\nevent Odd-1: - ActionID\n"
        )
        self.assertEqual(sorted(output.splitlines()), sorted(expected.splitlines()))
        self.assertEqual(self.run_main("diff", self.server, self.server), (0, ""))

    def test_skeleton_has_the_names_and_not_the_texts(self):
        _, output = self.run_main("skeleton", self.server, "Known")
        for line in [
            "pub struct Known {",
            "    pub channel: Channel,",
            "    pub dest_channel: Option<Channel>,",
            "    pub extra_text: Option<String>,",
            '            channel: Channel::parse(message, "")?,',
            '            dest_channel: Channel::parse(message, "Dest"),',
            '            extra_text: text(message, "Extra-Text"),',
        ]:
            self.assertIn(line + "\n", output)
        self.assertNotIn("Text of the documentation", output)
        with self.assertRaises(SystemExit):
            self.run_main("skeleton", self.server, "Nothing")

    def test_skeleton_has_names_that_rust_accepts(self):
        _, output = self.run_main("skeleton", self.server, "Odd-1")
        self.assertIn("pub struct Odd1 {\n", output)
        self.assertIn('            type_: text(message, "Type"),\n', output)
        self.assertIn('            _100_rel: text(message, "100Rel"),\n', output)
        # The server writes a number there.
        self.assertIn("// TODO: `ReportXLoss` has a number instead of the X.\n", output)
        self.assertNotIn('"ReportXLoss"', output)

    def test_versions_with_other_parameters_are_compared(self):
        new = self.write("new/main/a.c", CHANNELS).parent.parent
        self.write("new/res/b.xml", MORE.replace('name="Old"', 'name="New"'))
        self.assertEqual(self.run_main("diff", self.server, new)[1], "action Odd: + New, - Old\n")

    def test_folder_without_documentation_is_an_error(self):
        with self.assertRaises(SystemExit):
            self.run_main("list", self.crate)

    def test_types_of_this_crate_are_found(self):
        events, actions = coverage.typed(coverage.CRATE)
        self.assertIn("Newchannel", events)
        self.assertIn("Cdr", events)
        self.assertIn("AgentConnect", events)
        self.assertIn("Queue", events["AgentConnect"])
        self.assertTrue({"Originate", "QueueStatus", "Park", "Command"} <= actions)
        # A name of an event is in the list of the reasons only if it has no type.
        for kind, name, _ in coverage.left_out(coverage.CRATE):
            self.assertNotIn(name, events if kind == "event" else actions)


if __name__ == "__main__":
    unittest.main()
