#!/usr/bin/env python3
"""The host android_compat/fixes.py picks for an old call that gave none, and the edits around it."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "android_compat"))
import fixes  # noqa: E402


def host(source: str) -> str | None:
    call = source.index(".entity()") + 1
    return fixes.host_near(source.encode(), call, call + len("entity()"))


class HostNear(unittest.TestCase):
    def test_the_called_method_names_it(self):
        self.assertEqual(host("fn f(a: &A) { p.entity().level(self) }"), "&*self")
        self.assertEqual(host("fn f(cx: &Cx) { let Some(l) = c.living(p.entity())?.with_item(cx.h(), 1) else {}; }"),
                         "&*cx.h()")

    def test_the_functions_parameter(self):
        self.assertEqual(host("fn f(server: &mut dyn ServerHost, p: PlayerRef) { let e = p.entity(); }"), "&*server")

    def test_a_closure_shadows_it(self):
        self.assertEqual(host("fn f(s: &S) { s.with(|host, tx| { let e = p.entity(); }) }"), "&*host")

    def test_a_contexts_getter(self):
        self.assertEqual(host("impl C { fn h(&self) -> &dyn ServerHost { self.x }\n fn l(&self) -> E { p.entity() } }"),
                         "&*self.h()")

    def test_none_in_reach(self):
        self.assertIsNone(host('fn f(p: PlayerRef) -> E { /* host */ p.entity() }'))


class Around(unittest.TestCase):
    def test_raw_id_prefers_the_line(self):
        source = b"fn f() { let a = x.id();\n old.find(|o| o == e.id()) }"
        at = source.index(b"==")
        self.assertEqual(fixes.raw_id(source, at, at + 2), source.index(b"e.id()") + 6)

    def test_lent_first(self):
        source = b"fn f() { a(); if !e.leash(host, p.entity_before(&*host)) { return; } }"
        statement, begin, end = fixes.lent_first(source, source.index(b"&*host"))
        self.assertEqual(source[begin:end], b"p.entity_before(&*host)")
        self.assertTrue(source[statement:].startswith(b"if !e"))
        self.assertIsNone(fixes.lent_first(b"fn f() { a(b, |x| { p.entity_before(&*host) }) }", 38))

    def test_codecs(self):
        source = b"AttachmentCodec { encode: |v| Ok(v.pair(1, 2)), decode: from_compound }"
        name, start, end = fixes.codec_field(source, source.index(b"|v|"))
        self.assertEqual((name, source[start:end]), ("encode", b"|v| Ok(v.pair(1, 2))"))
        self.assertIn("|v, _| {", fixes.codec_value(name, "|v| Ok(v.pair(1, 2))"))
        name, start, end = fixes.codec_field(source, source.index(b"from_"))
        self.assertEqual(fixes.codec_value(name, source[start:end].decode()), "|saved, _| from_compound(saved)")
        self.assertIsNone(fixes.codec_field(b"Other { encode: x }", 16))

    def test_a_codec_held_by_a_let_is_written_again(self):
        source = b"let codec = AttachmentCodec { encode: a, decode: b }; d.sync(codec)"
        written = fixes.sync_codec(source, source.rindex(b"codec"), "codec")
        self.assertEqual(written.count("let codec = AttachmentCodec { encode: a, decode: b };"), 2)
        self.assertNotIn("let", fixes.sync_codec(b"d.sync(CODEC)", 7, "CODEC"))


if __name__ == "__main__":
    unittest.main()
