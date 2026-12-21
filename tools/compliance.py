#!/usr/bin/env python3
"""Generates docs/COMPLIANCE.md: a mechanical compliance matrix of microrti against IEEE Std 1516.1-2025.

One row per service of clauses 4 to 10 with what the tree shows without running anything: is the engine
handler still a stub, does the engine build the callback, does the client offer the method, which tests
name the message; plus a short section for clause 11 (MOM) and 12.13 (Federate Protocol). Every cell is a
text search whose rule is written at the end of the generated document.

Sources, cross-checked (a disagreement is a warning on stderr and in the document, never a guess):
proto/*.proto, crates/microrti-engine/src/meta.rs, the service catalogue hla4-services.json and, when they
are present, spec/INDEX.md (clause headings) and the official FederateAmbassador.java (clause comments).

  python3 tools/compliance.py                 writes docs/COMPLIANCE.md and prints the summary
  python3 tools/compliance.py --check         exit 1 when docs/COMPLIANCE.md is out of date
  python3 tools/compliance.py --fail-on-stub  exit 1 while a stub or a never emitted callback remains
  python3 tools/compliance.py --json          rows, summary and warnings as JSON on stdout
The three modes write nothing and can be combined. Python 3 standard library only.
"""

import argparse
import glob
import json
import os
import re
import sys
import xml.etree.ElementTree as ET

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# The reference material is outside the repository: by default in its parent directory.
REFERENCE = os.environ.get("MICRORTI_REFERENCE", os.path.dirname(ROOT))
CATALOGUE = f"{REFERENCE}/microhla.org/research/hla4-services.json"
INDEX = f"{REFERENCE}/spec/INDEX.md"
JAVA = f"{REFERENCE}/spec/api/java/hla/rti1516_2025/FederateAmbassador.java"
OUTPUT = f"{ROOT}/docs/COMPLIANCE.md"
ENGINE, CLIENT, FEDPRO = (f"{ROOT}/crates/microrti-{name}" for name in ("engine", "client", "fedpro"))
SERVER = f"{ROOT}/crates/microrti"

GROUPS = {"4": "Federation management", "5": "Declaration management", "6": "Object management",
          "7": "Ownership management", "8": "Time management", "9": "Data distribution management",
          "10": "Support services"}  # fmt: skip
# Services without a Federate Protocol message (12.13.3.2): the client library implements them.
CLIENT_SIDE = ("10.57", "10.58", "10.59", "10.60")
# Raised by the common pre-checks of `dispatch`, not by the handlers: left out of the exception heuristic.
GENERAL = {"NotConnected", "FederateNotExecutionMember", "SaveInProgress", "RestoreInProgress", "RTIinternalError"}
KEYS = ("services", "stub_free", "alternatives", "implemented", "stubs", "emitted", "never_emitted", "untested",
        "exceptions_tested", "exceptions")  # fmt: skip


def read(path):
    with open(path, encoding="utf-8") as f:
        return f.read().replace("\r", "")


WORD = re.compile(r"[A-Z]+(?![a-z])|[A-Z][a-z0-9]*|[a-z0-9]+")  # the word splitting of prost
camel = lambda name: "".join(w[0].upper() + w[1:].lower() for w in WORD.findall(name))  # QueryGALT -> QueryGalt
snake = lambda name: "_".join(w.lower() for w in WORD.findall(name))  # QueryGALT -> query_galt
idents = lambda code: set(re.findall(r"[A-Za-z_]\w*", code))

# ---- Rust sources: comments and literals are blanked (offsets kept), after that braces can be counted ----

LEXEME = re.compile(
    r"""//[^\n]*|/\*.*?\*/|b?r(#*)".*?"\1|b?"(?:\\.|[^"\\])*"|b?'(?:\\.[^'\n]{0,8}|[^\\'\n])'""", flags=re.S
)
CFG_TEST = re.compile(r"#\[cfg\(test\)\]\s*(?:#\[[^\]]*\]\s*)*")
TEST_MOD = re.compile(r"(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;")
TEST_FN = re.compile(r"#\[(?:\w+::)*test\b[^\]]*\]\s*(?:#\[[^\]]*\]\s*)*(?:pub\s+)?(?:async\s+)?fn\s+(\w+)")
FN = re.compile(r"\bfn\s+(\w+)\s*\(")
CALL = re.compile(r"(?:\.|\bfn\s+)(\w+)\s*\(")
STUB = re.compile(r"\b(?:not_implemented|todo\s*!|unimplemented\s*!)\s*\(")
ALIAS = re.compile(r"callback_request::CallbackRequest(?:\s+as\s+(\w+))?")
# What follows `Callback::X` when the alternative is matched, not built: `(_)`, `(..)`, or an argument list
# (parentheses nested at most three deep, enough for a pattern) followed by `=>`, `|`, `if` or a single `=`.
# Limit: a pattern inside a tuple or struct pattern that continues after it (`(X(m), other) =>`) counts as built.
MATCHED = re.compile(r"\s*\((?:\s*(?:_|\.\.)\s*\)|(?:[^()]|\((?:[^()]|\([^()]*\))*\))*\)[)\s]*(?:=>|\||if\b|=[^=]))")


def blank(text, literals):
    """Replaces the comments (and with `literals` the string and character literals) by spaces."""
    keep = lambda lexeme: not literals and not lexeme.startswith("/")
    return LEXEME.sub(lambda m: m.group(0) if keep(m.group(0)) else re.sub(r"[^\n]", " ", m.group(0)), text)


def block_end(code, start):
    """Offset after the `{...}` block that opens at or after `start` (in blanked code)."""
    depth = 0
    for m in re.compile(r"[{}]").finditer(code, start):
        depth += 1 if m.group() == "{" else -1
        if depth <= 0:
            return m.end()
    return len(code)


def blocks(sources, header):
    """The bodies of the `{...}` blocks that follow a match of `header`, for example `impl RtiAmbassador`."""
    found = [(code, m.end()) for code in sources.values() for m in re.finditer(header, code)]
    return "\n".join(code[start : block_end(code, start)] for code, start in found)


def load_crate(crate, literals=True):
    """Returns (production, tests): {path: code} with the part of each Rust file that is of that kind.

    Test code is everything under tests/, the items behind `#[cfg(test)]` and the files of the modules
    declared with `#[cfg(test)] mod name;`. Comments are blanked, literals too unless `literals` is false.
    """
    files, test_roots = {}, [f"{crate}/tests"]
    for path in sorted(p for top in ("src", "tests") for p in glob.glob(f"{crate}/{top}/**/*.rs", recursive=True)):
        text = read(path)
        code, spans = blank(text, True), []
        for m in CFG_TEST.finditer(code):
            if spans and m.start() < spans[-1][1]:
                continue  # inside a test item that is already cut out
            module = TEST_MOD.match(code, m.end())
            if module:
                is_root = os.path.basename(path) in ("mod.rs", "lib.rs", "main.rs")
                test_roots.append((os.path.dirname(path) if is_root else path[:-3]) + "/" + module.group(1))
            semi, brace = code.find(";", m.end()), code.find("{", m.end())
            has_block = 0 <= brace and (semi < 0 or brace < semi)
            spans.append((m.start(), block_end(code, m.end()) if has_block else (semi + 1 or len(code))))
        files[path] = (code if literals else blank(text, False), spans)
    prod, tests = {}, {}
    for path, (code, spans) in files.items():
        if any(path == root + ".rs" or path.startswith(root + "/") for root in test_roots):
            spans = [(0, len(code))]
        edges = [0] + [edge for span in spans for edge in span] + [len(code)]
        prod[path] = "\n".join(code[a:b] for a, b in zip(edges[0::2], edges[1::2]))
        tests[path] = "\n".join(code[a:b] for a, b in zip(edges[1::2], edges[2::2]))
    return prod, tests


class Tests:
    """Test code made searchable: (name, identifiers, method names) per file and per `#[test]` function."""

    def __init__(self, tests):
        self.files, self.functions = [], []
        for path, code in tests.items():
            self.files.append((path, idents(code), set(CALL.findall(code))))
            for m in TEST_FN.finditer(code):
                body = code[m.end() : block_end(code, m.end())]
                self.functions.append((m.group(1), idents(body), set(CALL.findall(body))))

    def evidence(self, names, methods=()):
        """(number of files, test functions) that name one of `names` or call / define one of `methods`."""
        hit = lambda unit: not names.isdisjoint(unit[1]) or not unit[2].isdisjoint(methods)
        return sum(map(hit, self.files)), [unit for unit in self.functions if hit(unit)]


def emitted_callbacks(prod):
    """Rust names of the CallbackRequest alternatives that production code of the engine constructs.

    Only in files that name `callback_request::CallbackRequest` themselves (with or without `as Alias`): the
    enum reached through `use super::*` is not seen, which errs towards `never emitted`.
    """
    found = set()
    for code in prod.values():
        names = {m.group(1) or "CallbackRequest" for m in ALIAS.finditer(code)}
        enum = "|".join(sorted(names | {"callback_request::CallbackRequest"}))
        for m in re.finditer(rf"\b(?:{enum})::([A-Z]\w*)", code) if names else ():
            if not MATCHED.match(code, m.end()):
                found.add(m.group(1))
    return found


# ---- the sources that say which services exist, and their cross-checks ----


def oneof(path, name):
    """Message types of the alternatives of `oneof <name>`, in declaration order."""
    src = re.sub(r"//[^\n]*|/\*.*?\*/", "", read(path), flags=re.S)
    m = re.search(r"oneof\s+%s\s*\{(.*?)\}" % name, src, flags=re.S)
    return re.findall(r"(\w+)\s+\w+\s*=\s*\d+\s*;", m.group(1)) if m else []


def differences(first, a, second, b, warn):
    """Warns about every key that two views of the same facts do not map to the same value."""
    for key in sorted(set(a) | set(b)):
        if a.get(key) != b.get(key):
            warn(f"{key} is {a.get(key, 'absent')} in {first} but {b.get(key, 'absent')} in {second}")


def build_rows(calls, callbacks, meta, catalogue, warn):
    """One row per service of clauses 4 to 10 with the alternatives that carry it; cross-checks the sources."""

    def new_row(clause, name, callback):
        kind = "callback" if callback else "client" if clause in CLIENT_SIDE else "service"
        return {"clause": clause, "name": name, "kind": kind, "items": []}

    services = [s for s in catalogue["services"] if 4 <= s["chapter"] <= 10]
    rows = {s["section"]: new_row(s["section"], s["name"], s["kind"] == "callback") for s in services}
    owner = {message: s["section"] for s in services for message in s["protobufMessages"]}
    listed = lambda callback: {
        message: f"{c} {rows[c]['name']}" for message, c in owner.items() if (rows[c]["kind"] == "callback") == callback
    }
    in_meta = {request: f"{clause} {name}" for request, (name, clause, _) in meta.items()}
    differences("meta.rs", in_meta, "the catalogue", listed(False), warn)
    alternative = lambda messages: dict.fromkeys(messages, "an alternative")
    differences("RTIambassador.proto", alternative(calls), "meta.rs", alternative(meta), warn)
    differences("FederateAmbassador.proto", alternative(callbacks), "the catalogue", alternative(listed(True)), warn)
    if os.path.exists(INDEX):  # the clause headings; † marks the RTI-initiated services
        heading = r"^  - ((?:[4-9]|10)\.\d+) (.+?) (†\s*)?[Ss]ervice : page \d+$"
        index = {m[0]: new_row(m[0], m[1].strip(), bool(m[2])) for m in re.findall(heading, read(INDEX), flags=re.M)}
        kind = lambda row: "callback" if row["kind"] == "callback" else "service"
        view = lambda table: {clause: f"{kind(row)} {row['name'].lower()}" for clause, row in table.items()}
        differences("INDEX.md", view(index), "the catalogue", view(rows), warn)
        rows = {**index, **rows}  # a heading that the catalogue lacks still gets its row
    else:
        warn(f"{INDEX} not found: clause headings not cross-checked")
    if os.path.exists(JAVA):  # the `// 4.4` comment above each method
        commented = {}
        for clause, method in re.findall(r"//\s*(\d+\.\d+)\s*\n\s*void\s+(\w+)\s*\(", read(JAVA)):
            commented.setdefault(method, set()).add(clause)
        api = {method: s["section"] for s in services if s["kind"] == "callback" for method in s["apiMethods"]}
        in_java = {method: ", ".join(sorted(clauses)) for method, clauses in commented.items()}
        differences("FederateAmbassador.java", in_java, "the catalogue", api, warn)
    else:
        warn(f"{JAVA} not found: clause comments of the callbacks not cross-checked")

    for message in calls + callbacks:  # meta.rs places a request, the catalogue a callback
        clause = meta[message][1] if message in meta else owner.get(message)
        if clause not in rows or (rows[clause]["kind"] == "callback") != (message in callbacks):
            warn(f"{message}: no clause known for this alternative, left out of the matrix")
        else:
            rows[clause]["items"].append({"alternative": message, "exceptions": meta.get(message, ("", "", []))[2]})
    for row in rows.values():
        if (row["kind"] == "client") == bool(row["items"]):
            problem = "a client-side service with an" if row["items"] else "not a client-side service and has no"
            warn(f"{row['clause']} {row['name']} is {problem} alternative")
    return sorted(rows.values(), key=lambda row: [int(part) for part in row["clause"].split(".")])


# ---- status and evidence ----


def fill(rows, engine_prod, engine_tests, warn):
    """Adds engine status, client status and test evidence to every item of every row."""
    handlers = {}  # function name -> bodies, for every function of the service modules
    for path, code in engine_prod.items():
        for m in FN.finditer(code) if path.startswith(f"{ENGINE}/src/services") else ():
            handlers.setdefault(m.group(1), []).append(code[m.end() : block_end(code, m.end())])
    emitted = emitted_callbacks(engine_prod)
    client_prod, client_tests = load_crate(CLIENT)
    # Exceptions the client library raises itself: their proof is in its tests and in the end-to-end tests.
    client_raised = set(re.findall(r"\bExceptionKind::(\w+)", "\n".join(client_prod.values())))
    methods = set(FN.findall(blocks(client_prod, r"\bimpl\s+RtiAmbassador\b")))
    variants = idents(blocks(client_prod, r"\benum\s+Callback\b"))
    callback_methods = set(FN.findall(blocks(client_prod, r"\btrait\s+FederateAmbassador\b")))
    tests, client_tests = Tests(engine_tests), Tests(client_tests)
    e2e_code = {path: code for path, code in load_crate(SERVER)[1].items() if path.startswith(f"{SERVER}/tests/")}
    e2e = Tests(e2e_code) if os.path.isdir(f"{SERVER}/tests") else None
    for row in rows:
        if row["kind"] == "client":
            row["items"] = [{"alternative": None, "exceptions": []}]
        for item in row["items"]:
            alt = item["alternative"]
            names = {alt, camel(alt)} if alt else set()
            files, functions = tests.evidence(names)
            if alt is None:
                method = "_".join(row["name"].lower().split())
                item.update(engine="client-side", client="method" if method in methods else "missing")
                files, functions = client_tests.evidence(names, {method})
            elif row["kind"] == "callback":
                method = snake(alt)
                item["engine"] = "emitted" if camel(alt) in emitted else "never emitted"
                handled = camel(alt) in variants and method in callback_methods
                item["client"] = "handled" if handled else "missing"
            else:
                method = snake(alt[: -len("Request")])
                bodies = handlers.get(method, [])
                if len(bodies) != 1:
                    warn(f"engine: {len(bodies)} functions `{method}` under src/services for {alt} ({row['clause']})")
                stub = any(STUB.search(body) for body in bodies)
                item["engine"] = "missing" if not bodies else "stub" if stub else "implemented"
                item["client"] = "method" if method in methods else "missing"
            specific = [e for e in item["exceptions"] if e not in GENERAL]
            library = []  # the client and end-to-end test functions that call the method of the alternative
            if alt and row["kind"] == "service":
                library = client_tests.evidence(names, {method})[1] + (e2e.evidence(names, {method})[1] if e2e else [])
            in_engine = lambda e: any(e in function[1] for function in functions)
            in_library = lambda e: e in client_raised and any(e in function[1] for function in library)
            tested = [e for e in specific if in_engine(e) or in_library(e)]
            item["exceptions"] = {"tested": tested, "untested": [e for e in specific if e not in tested]}
            item["tests"] = {"files": files, "functions": len(functions)}
            found = e2e.evidence(names, {method}) if e2e else None
            item["e2e"] = {"files": found[0], "functions": len(found[1])} if found else None


def done(item):
    return item["engine"] in ("implemented", "emitted") or (item["engine"], item["client"]) == ("client-side", "method")


def summarize(rows):
    """Totals per clause and overall. A service is stub-free when all its alternatives are implemented or
    emitted; `untested` counts the alternatives that no test file names at all."""
    clauses = {}
    for row in rows:
        s = clauses.setdefault(row["clause"].split(".")[0], dict.fromkeys(KEYS, 0))
        s["services"] += 1
        s["stub_free"] += bool(row["items"]) and all(done(item) for item in row["items"])
        for item in (i for i in row["items"] if i["alternative"]):
            column = {"implemented": "implemented", "emitted": "emitted", "never emitted": "never_emitted"}
            s["alternatives"] += 1
            s[column.get(item["engine"], "stubs")] += 1
            s["untested"] += not item["tests"]["files"] and not (item["e2e"] or {}).get("files")
            s["exceptions_tested"] += len(item["exceptions"]["tested"])
            s["exceptions"] += len(item["exceptions"]["tested"]) + len(item["exceptions"]["untested"])
    return clauses, {key: sum(s[key] for s in clauses.values()) for key in KEYS}


def mom_rows(warn):
    """Clause 11: per group of the standard MIM, how many of its names the engine code and tests mention."""
    found = sorted(glob.glob(f"{ROOT}/fom/HLAstandardMIM*.xml"))
    if not found:
        warn("fom/HLAstandardMIM*.xml not found: the MOM section is empty")
        return []
    root = ET.parse(found[-1]).getroot()
    ns = root.tag[: root.tag.find("}") + 1]
    name = lambda node: node.findtext(ns + "name")
    below_manager = lambda tag: [c for node in root.iter(tag) if name(node) == "HLAmanager" for c in node.findall(tag)]
    groups = {}
    for cls in below_manager(ns + "objectClass"):  # HLAfederate and HLAfederation
        groups[f"attributes of HLAmanager.{name(cls)}"] = [name(a) for a in cls.findall(ns + "attribute")]
    for scope in below_manager(ns + "interactionClass"):  # HLAfederate and HLAfederation
        for family in scope.findall(scope.tag):  # HLAadjust, HLArequest, HLAreport, HLAservice
            leaves = [name(leaf) for leaf in family.iter(scope.tag) if leaf.find(scope.tag) is None]
            groups[f"interactions HLAmanager.{name(scope)}.{name(family)}.*"] = leaves
    in_code, in_tests = (idents("\n".join(part.values())) for part in load_crate(ENGINE, literals=False))
    named = lambda names, where: len(set(names) & where)
    return [{"group": g, "defined": len(n), "in_code": named(n, in_code), "in_tests": named(n, in_tests)}
            for g, n in groups.items()]  # fmt: skip


def fedpro_rows(catalogue):
    """12.13: the session message types and the transports that the Federate Protocol crate names."""
    prod, tests = load_crate(FEDPRO)
    rows = []
    for message in catalogue.get("federateProtocol", {}).get("sessionMessageTypes", []):
        variant = "MessageType::" + camel(message["name"].split("_", 1)[1])
        code_refs, test_refs = (len(re.findall(rf"\b{variant}\b", "\n".join(part.values()))) for part in (prod, tests))
        rows.append(dict(message, variant=variant, code_refs=code_refs, test_refs=test_refs))
    return rows, sorted(idents(blocks(prod, r"\benum\s+TransportKind\b")))


# ---- rendering ----

RULES = """\
## How the cells are computed

Text searches by `tools/compliance.py` over the tree with comments blanked; nothing is executed.

* **Engine**: a federate-initiated alternative is a `stub` when its handler under `src/services` calls
  `not_implemented(` (or `todo!` / `unimplemented!`); `implemented` only says that the stub is gone. A callback
  alternative is `emitted` when engine code outside tests builds it (a `match` arm or a `let` pattern does not
  count) in a file that imports `callback_request::CallbackRequest`, whether or not that code is ever reached.
* **Client**: `method` when `impl RtiAmbassador` has a method named like the handler, `handled` when
  `enum Callback` has the variant and `trait FederateAmbassador` the method. The services of 10.57 to 10.60
  have no message (12.13.3.2) and exist only in the client.
* **Engine tests**: files / `#[test]` functions of the engine (`tests/` and `#[cfg(test)]` code) that name the
  request type or the callback alternative outside string literals; `1 / 0` means that only a helper names
  it. A test that reaches a service through a helper is not counted, one that merely mentions the type is:
  this shows attention, not coverage. Client-side services are searched by method name in the client tests.
* **End-to-end**: the same under `crates/microrti/tests`, where a call or a definition of the client
  method or `FederateAmbassador` method counts too; `n/a` when that directory does not exist.
* **Exceptions**: of the exceptions of the `ServiceMeta` row, minus the five that `dispatch` raises centrally
  (NotConnected, FederateNotExecutionMember, SaveInProgress, RestoreInProgress, RTIinternalError), how many
  an engine test function names together with the request type. An exception that the client library raises
  itself (`ExceptionKind::X` in its code outside tests) also counts when a test function of the client or an
  end-to-end test calls the client method of the alternative and names it: the engine cannot raise
  ConnectionFailed or CallNotAllowedFromWithinCallback, for example. A rough heuristic: sharing a test
  function does not prove that the exception is asserted for that request.
"""


def table(headers, rows):
    lines = ["| " + " | ".join(headers) + " |", "|" + " --- |" * len(headers)]
    return lines + ["| " + " | ".join(str(cell) for cell in row) + " |" for row in rows] + [""]


bold = lambda text, condition=True: f"**{text}**" if condition else str(text)


def matrix_row(row):
    def evidence(found):
        return "n/a" if found is None else f"{found['files']} / {found['functions']}" if found["files"] else "**none**"

    cells = [[], [], [], [], [], []]
    for item in row["items"]:
        tested, total = len(item["exceptions"]["tested"]), sum(map(len, item["exceptions"].values()))
        values = (
            f"`{item['alternative']}`" if item["alternative"] else "(no message)",
            bold(item["engine"], item["engine"] in ("stub", "missing", "never emitted")),
            bold(item["client"], item["client"] == "missing"),
            evidence(item["tests"]),
            evidence(item["e2e"]),
            bold(f"{tested}/{total}", not tested) if total else "-",
        )
        for cell, value in zip(cells, values):
            cell.append(value)
    kind = {"service": "service", "callback": "callback †", "client": "service (client)"}[row["kind"]]
    return [row["clause"], row["name"], kind] + ["<br>".join(cell) or "**no alternative**" for cell in cells]


def summary_lines(clauses, total, percent, service_count):
    cells = lambda s: [s[key] for key in KEYS[:8]] + [f"{s['exceptions_tested']} / {s['exceptions']}"]
    rows = [[f"{c} {GROUPS.get(c, '')}"] + cells(clauses[c]) for c in sorted(clauses, key=int)]
    rows.append([bold(cell) for cell in ["Total"] + cells(total)])
    headers = ["Clause", "Services", "Stub-free", "Alternatives", "Implemented", "Stubs", "Callbacks emitted",
               "Never emitted", "No test evidence", "Exceptions tested"]  # fmt: skip
    untested = 100.0 * total["untested"] / max(total["alternatives"], 1)
    overall = (
        f"**Overall: {total['implemented'] + total['emitted']} of {total['alternatives']} alternatives are "
        f"implemented or emitted ({percent:.1f} %).** {total['stub_free']} of {service_count} services are stub-free "
        f"(every alternative), {total['untested']} alternatives ({untested:.1f} %) have no test evidence at all."
    )
    return [overall, ""] + table(headers, rows)


def render(rows, summary, mom, fedpro, transports, warnings):
    out = ["# Compliance matrix: IEEE Std 1516.1-2025", ""]
    out += ["<!-- @generated by tools/compliance.py. Do not edit: run `python3 tools/compliance.py`. -->", ""]
    out += ["A mechanical view of the tree, not a certificate: every cell is a text search, the rules are at the"]
    out += ["end. A service with optional arguments has one line per alternative (12.13.3.3). Bold marks what is"]
    out += ["missing, † marks the RTI-initiated services. What MicroRTI claims, its limits, the choices it made where"]
    out += ["the standards leave room and its known deviations are in [CONFORMANCE.md](CONFORMANCE.md)."]
    out += ["", "## Summary", ""]
    out += summary
    if not os.path.isdir(f"{SERVER}/tests"):
        out += ["`crates/microrti/tests` does not exist in this tree: there is no end-to-end evidence.", ""]
    out += ["### Cross-check warnings", ""] + ([f"* {w}" for w in warnings] or ["None."]) + [""]
    headers = "Clause|Service|Kind|Alternative|Engine|Client|Engine tests|End-to-end|Exceptions".split("|")
    for chapter in sorted({row["clause"].split(".")[0] for row in rows}, key=int):
        out += [f"## Clause {chapter}: {GROUPS.get(chapter, '')}", ""]
        out += table(headers, [matrix_row(row) for row in rows if row["clause"].split(".")[0] == chapter])
    zero = lambda count: bold(count, count == 0)
    out += ["## Clause 11: Management object model (MOM)", ""]
    out += ["Names of the standard MIM that occur in the engine (as identifier or in a string literal), per group.", ""]
    mom_cells = [[f"`{g['group']}`", g["defined"], zero(g["in_code"]), zero(g["in_tests"])] for g in mom]
    out += table(["MIM group", "Defined", "Named in engine code", "Named in engine tests"], mom_cells)
    out += ["## Clause 12.13: HLA Federate Protocol", ""]
    out += ["References to each session message type in `crates/microrti-fedpro`, outside and inside tests.", ""]
    fedpro_cells = [[f"`{f['name']}` ({f['value']})", f"`{f['variant']}`", zero(f["code_refs"]), zero(f["test_refs"])]
                    for f in fedpro]  # fmt: skip
    out += table(["Message type", "Searched as", "Code references", "Test references"], fedpro_cells)
    out += ["Transports declared by `enum TransportKind`: " + (", ".join(transports) or bold("none")) + ".", ""]
    return "\n".join(out + [RULES])


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    for flag in ("--check", "--fail-on-stub", "--json"):
        parser.add_argument(flag, action="store_true")
    args = parser.parse_args()

    for path in (CATALOGUE, f"{ENGINE}/src/meta.rs", f"{ROOT}/proto/RTIambassador.proto"):
        if not os.path.exists(path):
            parser.error(f"required source not found: {path}")
    warnings = []
    calls = oneof(f"{ROOT}/proto/RTIambassador.proto", "callRequest")
    callbacks = oneof(f"{ROOT}/proto/FederateAmbassador.proto", "callbackRequest")
    catalogue = json.loads(read(CATALOGUE))
    row = r'request: "(\w+)",\s*name: "([^"]+)",\s*clause: "([\d.]+)",.*?exceptions: &\[(.*?)\]'  # a ServiceMeta
    found = re.findall(row, read(f"{ENGINE}/src/meta.rs"), flags=re.S)
    meta = {request: (name, clause, re.findall(r"E::(\w+)", raised)) for request, name, clause, raised in found}
    rows = build_rows(calls, callbacks, meta, catalogue, warnings.append)
    fill(rows, *load_crate(ENGINE), warnings.append)
    clauses, total = summarize(rows)
    percent = round(100.0 * (total["implemented"] + total["emitted"]) / max(total["alternatives"], 1), 1)
    mom = mom_rows(warnings.append)
    fedpro, transports = fedpro_rows(catalogue)
    summary = summary_lines(clauses, total, percent, len(rows))
    text = render(rows, summary, mom, fedpro, transports, warnings)

    log = sys.stderr if args.json else sys.stdout
    for warning in warnings:
        print("warning: " + warning, file=sys.stderr)
    if args.json:
        document = {"summary": {"clauses": clauses, "total": total, "percent": percent}, "rows": rows, "mom": mom,
                    "fedpro": {"messages": fedpro, "transports": transports}, "warnings": warnings}  # fmt: skip
        print(json.dumps(document, indent=1))
    else:
        print("\n".join(summary) + f"{len(warnings)} cross-check warning(s)")
    status = 0
    if args.fail_on_stub:
        open_items = [(row, item) for row in rows for item in row["items"] if not done(item)]
        for row, item in open_items:
            print(f"{item['engine']:<15}{row['clause']:<7}{item['alternative'] or row['name']}", file=log)
        print(f"{len(open_items)} stub(s) or never emitted callback(s) remain", file=log)
        status = 1 if open_items else 0
    current = read(OUTPUT) if os.path.exists(OUTPUT) else None
    if args.check:
        print("docs/COMPLIANCE.md is " + ("up to date" if current == text else "OUT OF DATE"), file=log)
        status = 1 if current != text else status
    elif not args.json and not args.fail_on_stub:
        with open(OUTPUT, "w", encoding="utf-8") as f:
            f.write(text)
        print(("unchanged" if current == text else "written") + "  docs/COMPLIANCE.md")
    return status


if __name__ == "__main__":
    sys.exit(main())
