#!/usr/bin/env python3
"""Generates the service table and the dispatch match of `microrti-engine`.

Inputs
  * proto/RTIambassador.proto            the CallRequest / CallResponse alternatives (this repository)
  * RTIambassador.java (official API)    clause comments (`// 4.2`) and `throws` lists
  * hla4-services.json (research notes)  service names in Title Case, clause, proto messages, API methods
  * spec/INDEX.md (optional)             clause headings, used to cross-check names and the service list

Outputs (run by hand from anywhere, commit the result)
  * crates/microrti-engine/src/meta.rs            completely generated
  * crates/microrti-engine/src/dispatch.rs        only the region between the `@generated` markers
  * crates/microrti-engine/src/services/<g>.rs    handler stubs, written only when the file does not exist

The three sources are cross-checked. Every disagreement is printed and makes the script fail (exit code 1,
nothing is written) instead of being resolved silently. Use `--check` to verify that the generated files
are up to date without writing anything.

Plain python3, standard library only. `rustfmt` is used to format the output when it is installed.
"""

from __future__ import annotations

import argparse
import glob
import json
import os
import re
import shutil
import subprocess
import sys
from dataclasses import dataclass, field

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# The reference material is outside the repository: by default in its parent directory.
REFERENCE = os.environ.get("MICRORTI_REFERENCE", os.path.dirname(ROOT))
DEFAULT_JAVA = os.path.join(REFERENCE, "spec/api/java/hla/rti1516_2025/RTIambassador.java")
DEFAULT_JSON = os.path.join(REFERENCE, "microhla.org/research/hla4-services.json")
DEFAULT_INDEX = os.path.join(REFERENCE, "spec/INDEX.md")
ENGINE = os.path.join(ROOT, "crates/microrti-engine")

# chapter -> (ServiceGroup variant, services module, display name)
GROUPS = {
    4: ("FederationManagement", "federation", "Federation Management"),
    5: ("DeclarationManagement", "declaration", "Declaration Management"),
    6: ("ObjectManagement", "object", "Object Management"),
    7: ("OwnershipManagement", "ownership", "Ownership Management"),
    8: ("TimeManagement", "time", "Time Management"),
    9: ("DataDistributionManagement", "ddm", "Data Distribution Management"),
    10: ("SupportServices", "support", "Support Services"),
}

# Services that have no Federate Protocol message (12.13.3.2): they live in the client library.
CALLBACK_MODEL_SERVICES = {"Evoke Callback", "Evoke Multiple Callbacks", "Enable Callbacks", "Disable Callbacks"}
# Java-only arguments of Connect: the federate ambassador is the session, the callback model is omitted
# over the Federate Protocol (12.13.3.2).
JAVA_ONLY_PARAMS = {"federateAmbassador", "callbackModel"}
# Protobuf fields that fold two Java methods (active / passive subscription) into one message.
PROTO_ONLY_FIELDS = {"active"}
# Protobuf field name -> Java parameter name, where the two APIs spell the same argument differently.
FIELD_ALIASES = {"rtiConfiguration": "configuration", "theObjectClass": "objectClass"}
# Relative order of the general exceptions in every throws list (later = higher precedence, see 1.6).
GENERAL_ORDER = ["SaveInProgress", "RestoreInProgress", "FederateNotExecutionMember", "NotConnected"]

# Services that answer while a federate save is in progress although the APIs declare `SaveInProgress`.
# The clause text decides: the preconditions (10.x.3) of these fourteen read services only require that
# no federate restore is in progress, and their exception lists (10.x.5) name the restore alone, whereas
# the write service next to each of them (10.35, 10.37 ...) names both the save and the restore. The Java
# and C++ APIs declare `SaveInProgress` for them, which allows an RTI to raise it and does not oblige it
# to. Their rows keep the exception list of the API and get `fails_during_save: false`.
# Keyed by clause: a clause that is listed here and does not exist, or does not declare `SaveInProgress`
# and `RestoreInProgress`, makes the script fail.
ANSWERS_DURING_SAVE = {
    "10.34": "Get Object Class Relevance Advisory Switch",
    "10.36": "Get Attribute Relevance Advisory Switch",
    "10.38": "Get Attribute Scope Advisory Switch",
    "10.40": "Get Interaction Relevance Advisory Switch",
    "10.42": "Get Convey Region Designator Sets Switch",
    "10.44": "Get Automatic Resign Directive",
    "10.46": "Get Service Reporting Switch",
    "10.48": "Get Exception Reporting Switch",
    "10.50": "Get Send Service Reports To File Switch",
    "10.52": "Get Auto Provide Switch",
    "10.53": "Get Delay Subscription Evaluation Switch",
    "10.54": "Get Advisories Use Known Class Switch",
    "10.55": "Get Allow Relaxed DDM Switch",
    "10.56": "Get Non Regulated Grant Switch",
}

BEGIN_MARK = "// @generated:begin route"
END_MARK = "// @generated:end route"


@dataclass
class JavaMethod:
    clause: str
    name: str
    params: list
    throws: list
    used: bool = False


@dataclass
class Service:
    """One CallRequest alternative with everything known about it."""

    request: str  # protobuf message name, e.g. QueryGALTRequest
    response: str
    fields: list
    name: str  # Title Case service name
    clause: str
    chapter: int
    java: JavaMethod
    notes: list = field(default_factory=list)

    @property
    def rust_request(self):
        return upper_camel(self.request)

    @property
    def rust_response(self):
        return upper_camel(self.response)

    @property
    def handler(self):
        return snake(self.request[: -len("Request")])

    @property
    def static(self):
        return snake(self.request).upper()

    @property
    def module(self):
        return GROUPS[self.chapter][1]


class Problems:
    def __init__(self):
        self.errors = []
        self.notes = []

    def error(self, text):
        self.errors.append(text)

    def note(self, text):
        self.notes.append(text)


# ---------------------------------------------------------------------------------------------------------
# naming (the same word splitting as prost / heck)


def words(name):
    return re.findall(r"[A-Z]+(?![a-z])|[A-Z][a-z0-9]*|[a-z0-9]+", name)


def upper_camel(name):
    return "".join(w[0].upper() + w[1:].lower() for w in words(name))


def snake(name):
    return "_".join(w.lower() for w in words(name))


# ---------------------------------------------------------------------------------------------------------
# parsers


def read(path):
    with open(path, encoding="utf-8") as f:
        return f.read().replace("\r", "")


def parse_proto(path):
    """Returns {message name: [(field name, type)]} in declaration order."""
    src = re.sub(r"/\*.*?\*/", "", read(path), flags=re.S)
    src = re.sub(r"//[^\n]*", "", src)
    messages = {}
    for m in re.finditer(r"^message\s+(\w+)\s*\{(.*?)^\}", src, flags=re.S | re.M):
        fields = re.findall(r"^\s*(?:repeated\s+)?([\w.]+)\s+(\w+)\s*=\s*\d+\s*;", m.group(2), flags=re.M)
        messages[m.group(1)] = [(name, typ) for typ, name in fields]
    return messages


def split_params(text):
    out, depth, cur = [], 0, ""
    for ch in text:
        depth += ch == "<"
        depth -= ch == ">"
        if ch == "," and depth == 0:
            out.append(cur.strip())
            cur = ""
        else:
            cur += ch
    if cur.strip():
        out.append(cur.strip())
    return out


def parse_java(path):
    """Returns the methods that carry a clause comment (`// 4.2`), in declaration order."""
    src = re.sub(r"/\*.*?\*/", "", read(path), flags=re.S)
    pattern = re.compile(
        r"(?P<comments>(?:[ \t]*//[^\n]*\n)+)[ \t]*(?P<ret>[\w<>\[\].,? ]+?)\s+(?P<name>\w+)\s*"
        r"\((?P<params>[^)]*)\)\s*(?:throws\s+(?P<throws>[^;{]*))?;",
        flags=re.S,
    )
    methods = []
    for m in pattern.finditer(src):
        clauses = re.findall(r"//\s*(\d+\.\d+)\s*$", m.group("comments"), flags=re.M)
        if len(clauses) != 1:
            continue
        params = [p.split()[-1] for p in split_params(m.group("params"))]
        throws = [t.strip() for t in (m.group("throws") or "").split(",") if t.strip()]
        methods.append(JavaMethod(clauses[0], m.group("name"), params, throws))
    return methods


def parse_exception_kinds(path):
    src = read(path)
    m = re.search(r"exception_kinds!\s*\{(.*?)\}", src, flags=re.S)
    return set(re.findall(r"\b([A-Za-z]\w*)\b", m.group(1))) if m else set()


def parse_index(path):
    """Returns {clause: (service name, is_callback)} from the headings of clauses 4 to 10."""
    out = {}
    for line in read(path).splitlines():
        m = re.match(r"^  - ((?:[4-9]|10)\.\d+) (.+?) (†\s*)?[Ss]ervice : page \d+$", line)
        if m:
            out[m.group(1)] = (m.group(2).strip(), bool(m.group(3)))
    return out


# ---------------------------------------------------------------------------------------------------------
# cross-checking


def build_services(messages, methods, catalogue, index, known_exceptions, problems):
    alternatives = [typ for _, typ in messages.get("CallRequest", [])]
    responses = [typ for _, typ in messages.get("CallResponse", [])]
    if not alternatives:
        problems.error("proto: message CallRequest has no alternatives")
    if responses[:1] != ["ExceptionData"]:
        problems.error("proto: the first CallResponse alternative is expected to be ExceptionData")
    for alt in alternatives:
        if not alt.endswith("Request"):
            problems.error(f"proto: CallRequest alternative {alt} does not end with 'Request'")
        elif alt[: -len("Request")] + "Response" not in responses:
            problems.error(f"proto: CallRequest alternative {alt} has no CallResponse alternative")
        if alt not in messages:
            problems.error(f"proto: message {alt} is not defined")
    for resp in responses[1:]:
        if resp[: -len("Response")] + "Request" not in alternatives:
            problems.error(f"proto: CallResponse alternative {resp} has no CallRequest alternative")

    by_request = {}
    json_services = [s for s in catalogue["services"] if s["kind"] == "service" and 4 <= s["chapter"] <= 10]
    for s in json_services:
        section, name = s["section"], s["name"]
        if int(section.split(".")[0]) != s["chapter"]:
            problems.error(f"json: {name}: section {section} is not in chapter {s['chapter']}")
        candidates = [m for m in methods if m.name in s["apiMethods"]]
        for api in s["apiMethods"]:
            if not any(m.name == api for m in candidates):
                problems.error(f"java: method {api} of {section} {name} not found (with a clause comment)")
        for m in candidates:
            if m.clause != section:
                problems.error(f"java/json: {m.name} is commented // {m.clause}, the catalogue says {section}")
        union = set().union(*[set(m.throws) for m in candidates]) if candidates else set()
        if union != set(s["exceptions"]):
            diff = sorted(union ^ set(s["exceptions"]))
            problems.error(f"java/json: exceptions of {section} {name} differ: {', '.join(diff)}")
        if not s["protobufMessages"]:
            if name not in CALLBACK_MODEL_SERVICES:
                problems.error(f"json: service {section} {name} has no CallRequest alternative")
            continue
        if name in CALLBACK_MODEL_SERVICES:
            problems.error(f"json: {section} {name} is a callback-model service but has protobuf messages")
        for request in s["protobufMessages"]:
            if request not in alternatives:
                problems.error(f"json/proto: {request} ({section} {name}) is not a CallRequest alternative")
                continue
            if request in by_request:
                problems.error(f"json: {request} is listed for two services")
                continue
            java, notes = match_java(request, messages[request], candidates, problems, f"{section} {name}")
            if java is None:
                continue
            java.used = True
            by_request[request] = Service(
                request=request,
                response=request[: -len("Request")] + "Response",
                fields=messages[request],
                name=name,
                clause=section,
                chapter=s["chapter"],
                java=java,
                notes=notes,
            )

    for alt in alternatives:
        if alt not in by_request and alt in messages:
            problems.error(f"proto/json: CallRequest alternative {alt} is not listed for any service")

    # Java methods of clauses 4 to 10 without an alternative must be explained.
    used_names = {m.name for m in methods if m.used}
    callback_model_methods = {
        api for s in json_services if s["name"] in CALLBACK_MODEL_SERVICES for api in s["apiMethods"]
    }
    for m in methods:
        if m.used or not 4 <= int(m.clause.split(".")[0]) <= 10:
            continue
        signature = f"{m.name}({', '.join(m.params)})"
        active_twin = m.name.replace("Passively", "")
        twin = next(
            (s for s in by_request.values() if s.java.name == active_twin and s.java.params == m.params), None
        )
        if m.name in callback_model_methods:
            problems.note(f"{m.clause} {signature}: client library only (12.13.3.2)")
        elif m.name in used_names:
            problems.note(f"{m.clause} {signature}: overload folded into the message of another overload")
        elif "Passively" in m.name and twin and any(f in PROTO_ONLY_FIELDS for f, _ in twin.fields):
            problems.note(f"{m.clause} {signature}: folded into {twin.request} (field 'active')")
            if set(m.throws) != set(twin.java.throws):
                problems.error(f"java: {signature} and {twin.java.name} have different throws lists")
        else:
            problems.error(f"java/proto: {m.clause} {signature} has no CallRequest alternative")

    for s in by_request.values():
        for exc in s.java.throws:
            if known_exceptions and exc not in known_exceptions:
                problems.error(f"java/core: {s.request}: exception {exc} is not a microrti_core::ExceptionKind")
        general = [e for e in s.java.throws if e in GENERAL_ORDER]
        if general != [e for e in GENERAL_ORDER if e in general]:
            problems.error(f"java: {s.request}: unexpected order of the general exceptions: {general}")
        if "SaveInProgress" in general and "FederateNotExecutionMember" not in general:
            problems.note(f"{s.clause} {s.request}: SaveInProgress without FederateNotExecutionMember (handler checks it)")

    for clause, name in ANSWERS_DURING_SAVE.items():
        rows = [s for s in by_request.values() if s.clause == clause]
        if not rows:
            problems.error(f"ANSWERS_DURING_SAVE: no service of clause {clause}")
        for s in rows:
            if s.name != name:
                problems.error(f"ANSWERS_DURING_SAVE: {clause} is {s.name}, not {name}")
            if "SaveInProgress" not in s.java.throws or "RestoreInProgress" not in s.java.throws:
                problems.error(f"ANSWERS_DURING_SAVE: {clause} {s.name} does not declare both exceptions")

    if index is not None:
        check_index(index, catalogue, problems)
    return [by_request[a] for a in alternatives if a in by_request], len(alternatives)


def match_java(request, fields, candidates, problems, where):
    """Finds the Java overload behind one request message by comparing argument names."""
    notes = []
    names = set()
    for name, _ in fields:
        if name in PROTO_ONLY_FIELDS:
            continue
        if name in FIELD_ALIASES:
            notes.append(f"field {name} is parameter {FIELD_ALIASES[name]} in Java")
        names.add(FIELD_ALIASES.get(name, name))
    exact = [m for m in candidates if set(m.params) - JAVA_ONLY_PARAMS == names]
    if len(exact) > 1:
        stem = request[: -len("Request")]
        prefixed = [m for m in exact if stem.startswith(m.name[0].upper() + m.name[1:])]
        longest = max((len(m.name) for m in prefixed), default=0)
        exact = [m for m in prefixed if len(m.name) == longest]
    if len(exact) != 1:
        shown = "; ".join(f"{m.name}({', '.join(m.params)})" for m in candidates) or "none"
        problems.error(
            f"proto/java: {where}: cannot match {request}({', '.join(sorted(names))}) with one Java method: {shown}"
        )
        return None, notes
    return exact[0], notes


def check_index(index, catalogue, problems):
    in_json = {}
    for s in catalogue["services"]:
        if 4 <= s["chapter"] <= 10:
            in_json[s["section"]] = s
    for clause, (name, is_callback) in index.items():
        s = in_json.get(clause)
        if s is None:
            problems.error(f"index/json: clause {clause} {name} is missing in the catalogue")
            continue
        if s["name"].lower() != name.lower():
            problems.error(f"index/json: clause {clause} is '{name}' in the standard, '{s['name']}' in the catalogue")
        if (s["kind"] == "callback") != is_callback:
            problems.error(f"index/json: clause {clause} {name}: service / callback kind differs")
    for clause, s in in_json.items():
        if clause not in index:
            problems.error(f"index/json: catalogue entry {clause} {s['name']} is not a clause heading")


def check_prost_names(services, problems):
    """Compares the computed Rust names with the prost output when a build is available."""
    found = glob.glob(os.path.join(ROOT, "target/*/build/microrti-proto-*/out/rti1516_2025.fedpro.rs"))
    if not found:
        problems.note("prost output not found (run `cargo build -p microrti-proto`): Rust names not cross-checked")
        return
    src = read(max(found, key=os.path.getmtime))
    structs = set(re.findall(r"pub struct (\w+)", src))
    for s in services:
        for name in (s.rust_request, s.rust_response):
            if name not in structs:
                problems.error(f"prost: struct {name} (for {s.request}) not found in the generated Rust code")


# ---------------------------------------------------------------------------------------------------------
# code generation

META_HEADER = '''// @generated by tools/gen_engine_meta.py from proto/RTIambassador.proto, the official Java API
// (clause comments and throws lists) and the service catalogue. Do not edit: run the generator again.

//! Service metadata: one row per `CallRequest` alternative.
//!
//! The table drives the common pre-checks of `dispatch`, the handler stubs and the MOM service reports.
//! A service with optional arguments has several alternatives (12.13.3.3 g) and therefore several rows
//! with the same name and clause.

use microrti_core::ExceptionKind;
use microrti_core::ExceptionKind as E;
use microrti_proto::call_request::CallRequest as Req;
use microrti_proto::call_response::CallResponse as Resp;
use serde::{Deserialize, Serialize};

/// The seven HLA service groups (clauses 4 to 10).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ServiceGroup {
    /// Clause 4.
    FederationManagement,
    /// Clause 5.
    DeclarationManagement,
    /// Clause 6.
    ObjectManagement,
    /// Clause 7.
    OwnershipManagement,
    /// Clause 8.
    TimeManagement,
    /// Clause 9.
    DataDistributionManagement,
    /// Clause 10.
    SupportServices,
}

impl ServiceGroup {
    /// All service groups in clause order.
    pub const ALL: [ServiceGroup; 7] = [
        ServiceGroup::FederationManagement,
        ServiceGroup::DeclarationManagement,
        ServiceGroup::ObjectManagement,
        ServiceGroup::OwnershipManagement,
        ServiceGroup::TimeManagement,
        ServiceGroup::DataDistributionManagement,
        ServiceGroup::SupportServices,
    ];

    /// Position of the group, 0 for federation management to 6 for support services. This is also the
    /// value of the protobuf enumeration.
    pub const fn index(self) -> u32 {
        self as u32
    }

    /// Number of the clause that specifies the group (4 to 10).
    pub const fn clause(self) -> u32 {
        self as u32 + 4
    }

    /// Name of the group in Title Case.
    pub const fn name(self) -> &'static str {
        match self {
            ServiceGroup::FederationManagement => "Federation Management",
            ServiceGroup::DeclarationManagement => "Declaration Management",
            ServiceGroup::ObjectManagement => "Object Management",
            ServiceGroup::OwnershipManagement => "Ownership Management",
            ServiceGroup::TimeManagement => "Time Management",
            ServiceGroup::DataDistributionManagement => "Data Distribution Management",
            ServiceGroup::SupportServices => "Support Services",
        }
    }

    /// The protobuf enumerator of the group.
    pub const fn to_proto(self) -> microrti_proto::ServiceGroup {
        match self {
            ServiceGroup::FederationManagement => microrti_proto::ServiceGroup::FederationManagement,
            ServiceGroup::DeclarationManagement => microrti_proto::ServiceGroup::DeclarationManagement,
            ServiceGroup::ObjectManagement => microrti_proto::ServiceGroup::ObjectManagement,
            ServiceGroup::OwnershipManagement => microrti_proto::ServiceGroup::OwnershipManagement,
            ServiceGroup::TimeManagement => microrti_proto::ServiceGroup::TimeManagement,
            ServiceGroup::DataDistributionManagement => microrti_proto::ServiceGroup::DataDistributionManagement,
            ServiceGroup::SupportServices => microrti_proto::ServiceGroup::SupportServices,
        }
    }

    /// Converts the value of a protobuf enumeration field; `None` for a value that is not a service group.
    pub fn from_proto(value: i32) -> Option<Self> {
        usize::try_from(value).ok().and_then(|i| Self::ALL.get(i).copied())
    }
}

impl std::fmt::Display for ServiceGroup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// What the engine knows about one `CallRequest` alternative.
#[derive(Debug, PartialEq, Eq)]
pub struct ServiceMeta {
    /// Name of the `CallRequest` alternative (the protobuf message name, for example `QueryGALTRequest`).
    pub request: &'static str,
    /// Service name in Title Case as in the clause heading, for example `Publish Object Class Attributes`.
    pub name: &'static str,
    /// Clause that specifies the service, for example `5.2`.
    pub clause: &'static str,
    /// Service group of the clause.
    pub group: ServiceGroup,
    /// Method of the Java `RTIambassador` that corresponds to the alternative.
    pub java_method: &'static str,
    /// The service raises `NotConnected` before the Connect service has completed.
    pub requires_connection: bool,
    /// The service raises `FederateNotExecutionMember` when the federate is not joined.
    pub requires_membership: bool,
    /// The service raises `SaveInProgress`. False for the fourteen read services of clause 10 whose
    /// clause text (10.34.5 and the like) names the restore alone: they answer during a save although
    /// the API declares the exception, which therefore stays in `exceptions`.
    pub fails_during_save: bool,
    /// The service raises `RestoreInProgress`.
    pub fails_during_restore: bool,
    /// Exceptions of the service in the order of the API, which is the order of increasing precedence.
    pub exceptions: &'static [ExceptionKind],
}

impl ServiceMeta {
    /// True when the service can raise the exception.
    pub fn raises(&self, kind: ExceptionKind) -> bool {
        self.exceptions.contains(&kind)
    }

    /// Looks a row up by the name of its `CallRequest` alternative.
    pub fn find(request: &str) -> Option<&'static ServiceMeta> {
        ALL.iter().copied().find(|m| m.request == request)
    }
}

/// Typed view of a request message: its response message, its row of the table and the conversions from
/// and to the `CallRequest` / `CallResponse` alternatives.
pub trait ServiceRequest: Sized {
    /// Response message of the same service.
    type Response;

    /// Row of the service table.
    fn meta() -> &'static ServiceMeta;

    /// Wraps the request into its `CallRequest` alternative.
    fn into_call_request(self) -> Req;

    /// Extracts the response message; gives the response back when it is another alternative.
    fn response_from(response: Resp) -> Result<Self::Response, Resp>;
}

macro_rules! service_table {
    ($($request:ident => $response:ident, $meta:ident;)+) => {
        $(
            impl ServiceRequest for microrti_proto::$request {
                type Response = microrti_proto::$response;

                fn meta() -> &'static ServiceMeta {
                    &$meta
                }

                fn into_call_request(self) -> Req {
                    Req::$request(self)
                }

                fn response_from(response: Resp) -> Result<Self::Response, Resp> {
                    match response {
                        Resp::$response(v) => Ok(v),
                        other => Err(other),
                    }
                }
            }
        )+

        /// All rows in the order of the `CallRequest` alternatives.
        pub static ALL: &[&ServiceMeta] = &[$(&$meta,)+];

        /// Row of a request. The match is exhaustive: a new alternative in the protobuf file does not
        /// compile until the generator has run again.
        pub fn meta_of(request: &Req) -> &'static ServiceMeta {
            match request {
                $(Req::$request(_) => &$meta,)+
            }
        }

        /// One request per alternative with all fields at their protobuf default, in the order of the
        /// alternatives (for table-driven tests and tools).
        pub fn default_requests() -> Vec<Req> {
            vec![$(Req::$request(Default::default()),)+]
        }
    };
}
'''


def gen_meta(services):
    out = [META_HEADER, "service_table! {"]
    for s in services:
        out.append(f"    {s.rust_request} => {s.rust_response}, {s.static};")
    out.append("}")
    for s in services:
        throws = ", ".join(f"E::{e}" for e in s.java.throws)
        t = s.java.throws
        out.append("")
        out.append(f"/// {s.name} ({s.clause}): `{s.request}`.")
        out.append(f"pub static {s.static}: ServiceMeta = ServiceMeta {{")
        out.append(f'    request: "{s.request}",')
        out.append(f'    name: "{s.name}",')
        out.append(f'    clause: "{s.clause}",')
        out.append(f"    group: ServiceGroup::{GROUPS[s.chapter][0]},")
        out.append(f'    java_method: "{s.java.name}",')
        out.append(f"    requires_connection: {str('NotConnected' in t).lower()},")
        out.append(f"    requires_membership: {str('FederateNotExecutionMember' in t).lower()},")
        fails_during_save = "SaveInProgress" in t and s.clause not in ANSWERS_DURING_SAVE
        out.append(f"    fails_during_save: {str(fails_during_save).lower()},")
        out.append(f"    fails_during_restore: {str('RestoreInProgress' in t).lower()},")
        out.append(f"    exceptions: &[{throws}],")
        out.append("};")
    return "\n".join(out) + "\n"


def gen_route(services):
    out = [
        f"{BEGIN_MARK} (tools/gen_engine_meta.py): do not edit by hand up to the end marker",
        "/// Calls the handler of the request and wraps its result into the matching `CallResponse` alternative.",
        "fn route(ctx: &mut Ctx<'_>, request: Req) -> Resp {",
        "    match request {",
    ]
    for s in services:
        out.append(
            f"        Req::{s.rust_request}(r) => "
            f"wrap(services::{s.module}::{s.handler}(ctx, r), Resp::{s.rust_response}),"
        )
    out += ["    }", "}", END_MARK]
    return "\n".join(out)


def gen_stub(s, prefix=""):
    """One handler stub; `prefix` qualifies the message types when the file does not import them."""
    return (
        f"/// {s.name} ({s.clause}).\n"
        f"pub(crate) fn {s.handler}(\n"
        f"    ctx: &mut Ctx<'_>,\n"
        f"    req: {prefix}{s.rust_request},\n"
        f") -> RtiResult<{prefix}{s.rust_response}> {{\n"
        f"    Err(not_implemented(ctx, &req))\n"
        f"}}\n"
    )


def gen_services_file(chapter, services):
    mine = [s for s in services if s.chapter == chapter]
    types = sorted({s.rust_request for s in mine} | {s.rust_response for s in mine})
    out = [
        f"//! Clause {chapter} handlers: {GROUPS[chapter][2].lower()}.",
        "//!",
        "//! One function per `CallRequest` alternative. The stubs were generated once by",
        "//! `tools/gen_engine_meta.py`; this file is edited by hand and never overwritten.",
        "",
        "use microrti_core::RtiResult;",
        "use microrti_proto::{" + ", ".join(types) + "};",
        "",
        "use crate::dispatch::Ctx;",
        "use crate::services::not_implemented;",
    ]
    for s in mine:
        out.append("")
        out.append(gen_stub(s).rstrip("\n"))
    return "\n".join(out) + "\n"


def rustfmt(text, problems):
    exe = shutil.which("rustfmt") or os.path.expanduser("~/.cargo/bin/rustfmt")
    if not os.path.exists(exe):
        problems.note("rustfmt not found: output is not formatted, run `cargo fmt --all`")
        return text
    cmd = [exe, "--edition", "2024", "--config-path", os.path.join(ROOT, "rustfmt.toml")]
    done = subprocess.run(cmd, input=text, capture_output=True, text=True)
    if done.returncode != 0:
        problems.error("rustfmt failed: " + done.stderr.strip()[:400])
        return text
    return done.stdout


def splice_route(path, route, problems):
    """Replaces the marked region of dispatch.rs and returns the new file content."""
    if not os.path.exists(path):
        problems.error(f"{os.path.relpath(path, ROOT)} does not exist: it holds the hand-written dispatch code")
        return None
    text = read(path)
    begin, end = text.find(BEGIN_MARK), text.find(END_MARK)
    if begin < 0 or end < begin:
        problems.error(f"{os.path.relpath(path, ROOT)}: markers '{BEGIN_MARK}' / '{END_MARK}' not found")
        return None
    end_of_line = text.find("\n", end)
    return text[:begin] + route + (text[end_of_line:] if end_of_line >= 0 else "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--java", default=DEFAULT_JAVA, help="path of the official RTIambassador.java")
    parser.add_argument("--json", default=DEFAULT_JSON, help="path of hla4-services.json")
    parser.add_argument("--index", default=DEFAULT_INDEX, help="path of spec/INDEX.md (skipped when missing)")
    parser.add_argument("--check", action="store_true", help="verify the files on disk, write nothing")
    parser.add_argument("--append-stubs", action="store_true", help="append stubs of missing handlers")
    parser.add_argument("--verbose", action="store_true", help="print the notes and the whole mapping")
    args = parser.parse_args()

    problems = Problems()
    messages = parse_proto(os.path.join(ROOT, "proto/RTIambassador.proto"))
    methods = parse_java(args.java)
    catalogue = json.loads(read(args.json))
    index = parse_index(args.index) if os.path.exists(args.index) else None
    if index is None:
        problems.note(f"{args.index} not found: clause headings not cross-checked")
    known = parse_exception_kinds(os.path.join(ROOT, "crates/microrti-core/src/exception.rs"))
    services, alternatives = build_services(messages, methods, catalogue, index, known, problems)
    check_prost_names(services, problems)

    statics = {}
    handlers = {}
    for s in services:
        if statics.setdefault(s.static, s.request) != s.request:
            problems.error(f"naming: {s.request} and {statics[s.static]} give the same static {s.static}")
        if handlers.setdefault((s.module, s.handler), s.request) != s.request:
            problems.error(f"naming: {s.request} and {handlers[(s.module, s.handler)]} give the same handler")

    print(f"CallRequest alternatives: {alternatives}, mapped: {len(services)}")
    print(f"Java methods with a clause comment: {len(methods)}, behind an alternative: {sum(m.used for m in methods)}")
    print(f"{'service group':<32}{'clause':>7}{'services':>10}{'alternatives':>14}")
    json_services = [s for s in catalogue["services"] if s["kind"] == "service" and 4 <= s["chapter"] <= 10]
    for chapter, (_, _, title) in GROUPS.items():
        mine = [s for s in services if s.chapter == chapter]
        total = sum(1 for s in json_services if s["chapter"] == chapter)
        mapped = len({s.clause for s in mine})
        extra = "" if mapped == total else f"  ({total - mapped} without a message, 12.13.3.2)"
        print(f"{title:<32}{chapter:>7}{mapped:>10}{len(mine):>14}{extra}")
    print(f"{'total':<32}{'':>7}{len({s.clause for s in services}):>10}{len(services):>14}")

    if args.verbose:
        for s in services:
            print(f"  {s.clause:<6}{s.request} -> {s.java.name}({', '.join(s.java.params)}) [{s.module}::{s.handler}]")
            for n in s.notes:
                print(f"         note: {n}")
    if problems.errors:
        print(f"\n{len(problems.errors)} mismatch(es), nothing written:")
        for e in problems.errors:
            print("  ERROR " + e)
        return 1

    outputs = {}  # path -> content
    outputs[os.path.join(ENGINE, "src/meta.rs")] = rustfmt(gen_meta(services), problems)
    dispatch_path = os.path.join(ENGINE, "src/dispatch.rs")
    spliced = splice_route(dispatch_path, gen_route(services), problems)
    if spliced is not None:
        outputs[dispatch_path] = rustfmt(spliced, problems)
    for chapter, (_, module, _) in GROUPS.items():
        path = os.path.join(ENGINE, f"src/services/{module}.rs")
        mine = [s for s in services if s.chapter == chapter]
        if not os.path.exists(path):
            outputs[path] = rustfmt(gen_services_file(chapter, services), problems)
            continue
        text = read(path)
        missing = [s for s in mine if not re.search(rf"\bfn {s.handler}\s*\(", text)]
        for s in missing:
            problems.note(f"services/{module}.rs: handler {s.handler} is missing")
        if missing and args.append_stubs:
            stubs = "\n".join(gen_stub(s, "microrti_proto::") for s in missing)
            outputs[path] = rustfmt(text.rstrip("\n") + "\n\n" + stubs, problems)
        elif missing:
            problems.error(f"services/{module}.rs lacks {len(missing)} handler(s): run again with --append-stubs")

    if args.verbose or problems.errors:
        for n in problems.notes:
            print("  note: " + n)
    else:
        print(f"{len(problems.notes)} note(s) (folded overloads, client-only services...): see --verbose")
    if problems.errors:
        print(f"\n{len(problems.errors)} problem(s), nothing written:")
        for e in problems.errors:
            print("  ERROR " + e)
        return 1

    stale = 0
    for path, content in outputs.items():
        rel = os.path.relpath(path, ROOT)
        current = read(path) if os.path.exists(path) else None
        if current == content:
            print(f"  up to date  {rel}")
        elif args.check:
            stale += 1
            print(f"  STALE       {rel}")
        else:
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "w", encoding="utf-8") as f:
                f.write(content)
            print(f"  written     {rel}")
    return 1 if stale else 0


if __name__ == "__main__":
    sys.exit(main())
