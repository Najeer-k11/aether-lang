#!/usr/bin/env python3
"""Writes syntaxes/*.json. The words come from spec/02-syntax.md, section 2."""
import json
import pathlib

here = pathlib.Path(__file__).parent
NOT_FIELD = r"(?<![^.]\.)"  # after a `.`, a keyword is an ordinary name; `..` is a range


def words(text):
    return NOT_FIELD + r"\b(" + "|".join(text.split()) + r")\b"


def rule(name, match, **captures):
    made = {"match": match}
    if name:
        made["name"] = name + ".aether"
    if captures:
        made["captures"] = {k[1:]: {"name": v + ".aether"} for k, v in captures.items()}
    return made


def use(*names):
    return [{"include": "#" + n} for n in names]


def string(name, begin, end, *inside):
    return {
        "name": name + ".aether", "begin": begin, "end": end,
        "beginCaptures": {"0": {"name": "punctuation.definition.string.begin.aether"}},
        "endCaptures": {"0": {"name": "punctuation.definition.string.end.aether"}},
        "patterns": use(*inside),
    }


ESCAPE = r"\\(u\{[0-9A-Fa-f_]+\}|x[0-9A-Fa-f]{2}|.)"
grammar = {
    "$schema": "https://raw.githubusercontent.com/martinring/tmlanguage/master/tmlanguage.json",
    "name": "AETHER",
    "scopeName": "source.aether",
    "patterns": use("code"),
    "repository": {
        "code": {"patterns": use(
            "comments", "strings", "imports", "attributes", "numbers", "declarations", "keywords", "calls", "names", "signs"
        )},
        "comments": {"patterns": [
            rule("comment.line.documentation", r"///.*$"),
            rule("comment.line.double-slash", r"//.*$"),
            {"include": "#block_comment"},
        ]},
        "block_comment": {
            "name": "comment.block.aether", "begin": r"/\*", "end": r"\*/", "patterns": use("block_comment"),
        },
        "strings": {"patterns": [
            string("string.quoted.triple", '"""', '"""', "escapes", "inserted"),
            string("string.quoted.other.raw", r'\br(#+)"', r'"\1'),
            string("string.quoted.other.raw", r'\br"', r'"|$'),
            string("string.quoted.double.bytes", r'\bb"', r'"|$', "escapes"),
            string("string.quoted.double", '"', r'"|$', "escapes", "inserted"),
            rule("string.quoted.single", r"(?:\bb)?'(" + ESCAPE + r"|[^'\\\n])'"),
        ]},
        "escapes": {"patterns": [
            rule("constant.character.escape", ESCAPE),
            rule("constant.character.escape", r"\{\{|\}\}"),
        ]},
        # "{total:.2}": an expression, and how to write it
        "inserted": {
            "name": "meta.interpolation.aether", "contentName": "meta.embedded.line.aether",
            "begin": r"\{", "end": r"\}|(?=\"\s*$)|$",
            "beginCaptures": {"0": {"name": "punctuation.section.embedded.begin.aether"}},
            "endCaptures": {"0": {"name": "punctuation.section.embedded.end.aether"}},
            "patterns": [rule("constant.other.placeholder", r":[^}\"\n]*(?=\})")] + use("nested", "code"),
        },
        "nested": {"patterns": [
            {"begin": r"\(", "end": r"\)|(?=\"\s*$)|$", "patterns": use("nested", "code")},
            {"begin": r"\[", "end": r"\]|(?=\"\s*$)|$", "patterns": use("nested", "code")},
            {"begin": r"\{", "end": r"\}|(?=\"\s*$)|$", "patterns": use("nested", "code")},
        ]},
        "imports": {"patterns": [
            rule(None, r"^\s*(?:(export)\s+)?(import)\s+(c)\s+(?=\")", _1="keyword.control.import", _2="keyword.control.import", _3="storage.type"),
            rule(None, r"^\s*(?:(export)\s+)?(import)\s+(?:([a-z_]\w*)\s*(=)\s*)?([a-z_]\w*(?:\.[a-z_]\w*)*)",
                 _1="keyword.control.import", _2="keyword.control.import", _3="entity.name.namespace",
                 _4="keyword.operator.assignment", _5="entity.name.namespace"),
        ]},
        "attributes": {"patterns": [rule("entity.name.function.decorator", r"@[a-z_]\w*")]},
        "numbers": {"patterns": [
            rule("constant.numeric", r"\b(0x[0-9A-Fa-f_]+|0o[0-7_]+|0b[01_]+)([ui](8|16|32|64|128|size))?\b"),
            rule("constant.numeric", r"\b[0-9][0-9_]*(\.[0-9][0-9_]*)?([eE][+-]?[0-9_]+)?([ui](8|16|32|64|128|size)|f32|f64)?\b"),
        ]},
        "declarations": {"patterns": [
            rule(None, NOT_FIELD + r"\b(type|ability)\s+([A-Z]\w*)", _1="storage.type", _2="entity.name.type"),
            rule(None, NOT_FIELD + r"\b(const)\s+([A-Z]\w*)", _1="storage.modifier", _2="variable.other.constant"),
            rule(None, NOT_FIELD + r"\b(static)\s+(?:(var)\s+)?([A-Z]\w*)", _1="storage.modifier", _2="storage.modifier", _3="variable.other.constant"),
            # Words that only mean something in their place
            rule(None, r"(?<=[\w\]])\s+(has)(?=\s*\{)", _1="storage.type"),
            rule(None, r"(?<=[\w\])}])\s+(can)(?=\s+[A-Z])", _1="storage.type"),
            rule(None, r"(?<=[\w\])?])\s+(from|uses|forbids|where|as|at|escaping)(?=\s+[\w(\[\"])(?!\s+(?:and|or|not|is|in|else)\b)", _1="storage.modifier"),
            rule(None, r"=\s*(distinct)(?=\s+\w)", _1="storage.modifier"),
        ]},
        "keywords": {"patterns": [
            rule("keyword.operator.word", words("and or not is in")),
            rule("keyword.control", words("if else when for while repeat break continue return yield try catch fail region scope spawn select par simd trust")),
            rule("storage.modifier", words("edit move out copy export extern static comptime view any some")),
            rule("storage.type", words("let var const type ability")),
            rule("constant.language", words("true false null")),
            rule("variable.language", words("self")),
        ]},
        "calls": {"patterns": [
            rule("entity.name.function", r"\b[a-z_]\w*(?=(\[[^\]\n()]*\])?\()"),
            rule("entity.name.function", r"(?<=^|\s|\.)[a-z_]\w*(?=\s\{(\s*$|\s.*=>|[^\"]*\}\s*$))"),
        ]},
        "names": {"patterns": [
            rule("support.type.primitive", words("u8 u16 u32 u64 u128 usize i8 i16 i32 i64 i128 isize f32 f64 bool char str")),
            rule("constant.language", r"\b(None|Some|Ok|Err)\b"),
            rule("variable.other.constant", r"\b[A-Z][A-Z0-9_]+\b"),
            rule("entity.name.type", r"\b[A-Z]\w*\b"),
            rule("variable.parameter", r"(?<=[(,{]|[(,{]\s|^|\s)[a-z_]\w*(?=:\s)"),
            rule("variable.other.property", r"(?<=[^.]\.)[a-z_]\w*\b"),
            rule("variable.other.readwrite", r"\b[a-z_]\w*\b"),
        ]},
        "signs": {"patterns": [
            rule("keyword.operator.arrow", r"->|=>|\|>"),
            rule("keyword.operator.range", r"\.\.[<=]?"),
            rule("keyword.operator.comparison", r"==|!=|<=|>="),
            rule("keyword.operator.assignment", r"(<<|>>|[-+*/%&|^])?="),
            rule("keyword.operator", r"<<|>>|[-+*/%&|^~!?<>]"),
            rule("punctuation.separator", r"[,;:]"),
            rule("punctuation.accessor", r"\."),
        ]},
    },
}
markdown = {
    "scopeName": "markdown.aether.codeblock",
    "injectionSelector": "L:text.html.markdown",
    "patterns": [{"include": "#block"}],
    "repository": {"block": {
        "name": "markup.fenced_code.block.markdown",
        "begin": r"(^|\G)(\s*)(`{3,}|~{3,})\s*(?i:(aether|ae)(\s[^`]*)?$)",
        "end": r"(^|\G)(\2|\s{0,3})(\3)\s*$",
        "beginCaptures": {
            "3": {"name": "punctuation.definition.markdown"}, "4": {"name": "fenced_code.block.language.markdown"},
        },
        "endCaptures": {"3": {"name": "punctuation.definition.markdown"}},
        "patterns": [{
            "begin": r"(^|\G)(\s*)(.*)", "while": r"(^|\G)(?!\s*([`~]{3,})\s*$)",
            "contentName": "meta.embedded.block.aether", "patterns": [{"include": "source.aether"}],
        }],
    }},
}
for name, made in (("aether", grammar), ("markdown", markdown)):
    (here / "syntaxes" / f"{name}.tmLanguage.json").write_text(json.dumps(made, indent=2, ensure_ascii=False) + "\n")
