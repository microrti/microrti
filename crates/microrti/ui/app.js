// The administration page: a client of the administration API (docs/ADMIN-API.md), like microrti-cli.
//
// The names and the values it shows come from federates. They only ever become text nodes and attributes
// set one by one: no markup is parsed, no style or script attribute is written, and every listener is on
// the document. The page thus runs under a strict Content-Security-Policy.
//
// Formatted with Prettier, at 110 columns. No build, no dependency: the server gives this file as it is.

/* ---------- The API ---------- */

// Every operation of the API, by its operationId: the only way the page calls it. A test of the server
// compares this table with its routes, so that no operation is left without a place in the page.
const OPERATIONS = {
  getServer: ["GET", "/v1/server"],
  getSettings: ["GET", "/v1/server/settings"],
  getEnvironment: ["GET", "/v1/server/environment"],
  setLogFilter: ["PUT", "/v1/server/log"],
  getAuthorization: ["GET", "/v1/server/authorization"],
  getDump: ["GET", "/v1/server/dump"],
  shutdown: ["POST", "/v1/server/shutdown"],
  getCaller: ["GET", "/v1/caller"],
  createPageTicket: ["POST", "/v1/page/ticket"],
  createPageToken: ["POST", "/v1/page/token"],
  endPageToken: ["DELETE", "/v1/page/token"],
  getOverview: ["GET", "/v1/overview"],
  listEvents: ["GET", "/v1/events"],
  streamEvents: ["GET", "/v1/events/stream"],
  getEvent: ["GET", "/v1/events/{seq}"],
  listSessions: ["GET", "/v1/sessions"],
  getSession: ["GET", "/v1/sessions/{id}"],
  closeSession: ["DELETE", "/v1/sessions/{id}"],
  listFederations: ["GET", "/v1/federations"],
  getFederation: ["GET", "/v1/federations/{federation}"],
  destroyFederation: ["DELETE", "/v1/federations/{federation}"],
  getFom: ["GET", "/v1/federations/{federation}/fom"],
  listFomModules: ["GET", "/v1/federations/{federation}/fom/modules"],
  getFomModule: ["GET", "/v1/federations/{federation}/fom/modules/{index}"],
  getTime: ["GET", "/v1/federations/{federation}/time"],
  listSyncPoints: ["GET", "/v1/federations/{federation}/sync-points"],
  listObjects: ["GET", "/v1/federations/{federation}/objects"],
  getObject: ["GET", "/v1/federations/{federation}/objects/{object}"],
  listLostFederates: ["GET", "/v1/federations/{federation}/lost-federates"],
  diagnoseJoin: ["POST", "/v1/federations/{federation}/diagnose-join"],
  streamTraffic: ["GET", "/v1/federations/{federation}/traffic/stream"],
  listFederates: ["GET", "/v1/federations/{federation}/federates"],
  getFederate: ["GET", "/v1/federations/{federation}/federates/{federate}"],
  getDeclarations: ["GET", "/v1/federations/{federation}/federates/{federate}/declarations"],
  getDdm: ["GET", "/v1/federations/{federation}/federates/{federate}/ddm"],
  listKnownObjects: ["GET", "/v1/federations/{federation}/federates/{federate}/known-objects"],
  getPerformance: ["GET", "/v1/federations/{federation}/federates/{federate}/performance"],
  listExceptions: ["GET", "/v1/federations/{federation}/federates/{federate}/exceptions"],
  getTrace: ["GET", "/v1/federations/{federation}/federates/{federate}/trace"],
  setTrace: ["PUT", "/v1/federations/{federation}/federates/{federate}/trace"],
  streamTrace: ["GET", "/v1/federations/{federation}/federates/{federate}/trace/stream"],
  resignFederate: ["POST", "/v1/federations/{federation}/federates/{federate}/resign"],
  listTraceRules: ["GET", "/v1/trace-rules"],
  addTraceRule: ["POST", "/v1/trace-rules"],
  removeTraceRule: ["DELETE", "/v1/trace-rules/{rule}"],
  getOpenApi: ["GET", "/v1/openapi.json"],
};

const ALL = { limit: 1000 };

/** The token this tab presents, and the role it gives. */
const door = { token: "", role: null, expires: null };

/** The path and the query of an operation. */
function address(id, args = {}, query = {}) {
  const path = OPERATIONS[id][1].replace(/\{(\w+)\}/g, (_, name) => encodeURIComponent(args[name]));
  const kept = Object.entries(query).filter(
    ([, value]) => value !== undefined && value !== null && value !== "",
  );
  return kept.length ? `${path}?${new URLSearchParams(kept)}` : path;
}

const refusal = (message, status, code) => Object.assign(new Error(message), { status, code });

// The characters of an address that the server reads, with some to spare.
const FARTHEST = 60000;

/** Whether a name can be in an address: a browser takes "." and ".." for something else. */
function addressable(name) {
  const itself = String(real(name));
  if (["", ".", ".."].includes(itself) || itself.length > FARTHEST) return false;
  return encodeURIComponent(itself).length <= FARTHEST - 200;
}

/** The address of an operation as the server knows it: with the names themselves. */
function target(id, args = {}, query = {}) {
  const itself = (given) => Object.fromEntries(Object.entries(given).map(([name, one]) => [name, real(one)]));
  if (!Object.values(args).every(addressable))
    throw refusal("no address can carry this name, so that the page cannot ask for it", 400, "no_address");
  if (Object.values(query).some((one) => String(real(one)).length > FARTHEST))
    throw refusal("this name is too long for an address", 400, "no_address");
  return address(id, itself(args), itself(query));
}

/** Calls an operation. An answer that is not a success becomes an error with `status`, `code`, `hint`. */
async function call(id, args, { query, body, accept, signal, keepalive } = {}) {
  const where = target(id, args, query);
  const headers = {};
  if (door.token) headers.Authorization = `Bearer ${door.token}`;
  if (accept) headers.Accept = accept;
  if (body !== undefined) headers["Content-Type"] = "application/json";
  const answer = await fetch(where, {
    method: OPERATIONS[id][0],
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
    cache: "no-store",
    credentials: "omit",
    redirect: "error",
    keepalive,
    signal: signal ?? AbortSignal.timeout(15000),
  });
  if (answer.ok) return answer;
  const said = tame(await answer.json().catch(() => null));
  const error = new Error(said?.error?.message ?? `the server answered ${answer.status}`);
  throw Object.assign(error, { status: answer.status, code: said?.error?.code, hint: said?.error?.hint });
}

/**
 * What an operation answers: `{ as_of, revision, data }`, another JSON document, or `{ data }` for XML. Its
 * texts are made readable, unless `exact`; `took` says for how long the page stood still to read it.
 */
async function read(id, args, options) {
  const answer = await call(id, args, options);
  const json = (answer.headers.get("content-type") ?? "").includes("json");
  if (options?.exact) return json ? answer.json() : { data: await answer.text() };
  const words = await allOf(answer);
  if (!json) return { data: words };
  const from = performance.now();
  const said = tame(JSON.parse(words));
  said.took = performance.now() - from;
  return said;
}

const MOST = 32e6; // characters of one answer, or of one record of a stream

/** The text of an answer, which is not read for ever. */
async function allOf(answer) {
  const reader = answer.body.pipeThrough(new TextDecoderStream()).getReader();
  const pieces = [];
  for (let size = 0; ;) {
    const { value: piece, done } = await reader.read();
    if (done) return pieces.join("");
    pieces.push(piece);
    size += piece.length;
    if (size > MOST) {
      reader.cancel().catch(() => {});
      throw refusal("the answer of the server is too long for this page", 200, "too_long");
    }
  }
}

/** Gives every record of a stream of JSON lines to `take`, with the line it came in. */
async function listen(id, args, { query, signal, take }) {
  const answer = await call(id, args, { query, signal, accept: "application/x-ndjson" });
  const reader = answer.body.pipeThrough(new TextDecoderStream()).getReader();
  let pieces = []; // of a line that has not ended yet
  let size = 0;
  for (;;) {
    const { value: piece, done } = await reader.read();
    if (done) return;
    let from = 0;
    for (let end = piece.indexOf("\n"); end >= 0; end = piece.indexOf("\n", from)) {
      const line = size > MOST ? "" : [...pieces, piece.slice(from, end)].join("");
      if (line.trim()) take(tame(JSON.parse(line)), line);
      [pieces, size, from] = [[], 0, end + 1];
    }
    size += piece.length - from;
    if (size > MOST) pieces = [];
    else pieces.push(piece.slice(from));
  }
}

/* ---------- What comes from outside ---------- */

// Names, values and messages come from federates, of any length and of any character. They are made
// readable once, as they are read, so that all the rest works on short texts that hide nothing. What is
// written out can be read back: `real` gives the name itself, for the requests.

const SHORT = 200; // the characters shown of a name or a value
const SENTENCES = ["message", "hint", "reason", "cause", "command", "findings", "error", "failure"];
const PLACES = ["executable", "working_directory", "rid_file", "service_report_file", "additional_settings"];
const LONGER = new Map([...[...SENTENCES, ...PLACES].map((name) => [name, 1000]), ["debug", 4000]]);
const EXACT = new Set(["next_cursor", "directory", "log_level", "services"]); // these go back as they came
const NAMES = new Set(["name", "federation", "federate_name", "federate_type", "qualified_name", "class"]);

// What could make a text pass for another: control, invisible and unassigned characters; the spaces that are
// not the plain one, and those at either end or in a row; marks with no letter to sit on, or too many of
// them; and what looks like a character written out.
const ODD =
  /[\p{C}\p{Zl}\p{Zp}\p{DI}\u2800]|(?! )\p{Zs}|^ | $|(?<= ) |(?<![\p{L}\p{N}\p{P}\p{S}\p{M}])\p{M}+|(?<=\p{M}{3})\p{M}|\\(?=u\{)/gu;
const suspect = /[^ -~]|^ | $| {2}|\\u\{/;
const escaped = (marks) => [...marks].map((mark) => `\\u{${mark.codePointAt(0).toString(16)}}`).join("");

// What can be put together into a character that looks the same: an e and its accent.
const PIECES = /[\p{M}\u1100-\u11ff]/u;
const inPieces = (words) =>
  [...words].map((one) => (PIECES.test(one) || one.normalize() !== one ? escaped(one) : one)).join("");

/** A text with its odd characters written out: two texts that differ look different. */
function spelled(words) {
  if (!suspect.test(words)) return words;
  const shown = words.replace(ODD, escaped);
  return shown.normalize() === shown ? shown : inPieces(shown);
}

/** A spelled text as it was. */
const unspelled = (words) =>
  words.replace(/\\u\{([0-9a-f]{1,6})\}/g, (written, digits) => {
    const code = parseInt(digits, 16);
    return code > 0x10ffff || (code >= 0xd800 && code <= 0xdfff) ? written : String.fromCodePoint(code);
  });

const longNames = new Map(); // a name cut short, as the page shows it → the name itself

/** The name itself of one that the page shows. */
const real = (shown) => (typeof shown === "string" ? (longNames.get(shown) ?? unspelled(shown)) : shown);

/** The start of a long text, which says so. */
function shortened(words, most, name) {
  // Built again, character by character: a mere slice would keep the whole text in memory.
  const start = [...words.slice(0, most)].filter((mark) => !/[\ud800-\udfff]/.test(mark) || mark.length > 1);
  const show = (more) => spelled(`${start.join("")}… (${words.length} characters${more})`);
  let shown = show("");
  if (!name) return shown;
  // Two names that start alike stay two names.
  for (let n = 2; n < 5 && longNames.has(shown) && longNames.get(shown) !== words; n += 1)
    shown = show(`, no. ${n}`);
  if (!longNames.has(shown)) longNames.set(shown, words);
  if (longNames.size > 30) longNames.delete(longNames.keys().next().value);
  return shown;
}

function readable(words, key) {
  if (EXACT.has(key)) return words;
  if (key === "raw") return words.length > 64 ? `${words.slice(0, 64)}… (${words.length / 2} octets)` : words;
  const most = LONGER.get(key) ?? SHORT;
  if (words.length > most) return shortened(words, most, NAMES.has(key));
  return key === "debug" ? words : spelled(words);
}

/** Makes readable every text of what the server says. */
function tame(said, key = "", depth = 0) {
  if (typeof said === "string") return readable(said, key);
  if (said === null || typeof said !== "object") return said;
  if (depth > 60) return "…";
  if (Array.isArray(said)) {
    for (const [index, one] of said.entries()) said[index] = tame(one, key, depth + 1);
    return said;
  }
  for (const [name, one] of Object.entries(said)) {
    const shown = readable(name, "");
    if (shown !== name) delete said[name];
    said[shown] = tame(one, name, depth + 1);
  }
  return said;
}

/* ---------- The door: how this tab gets its token ---------- */

const KEPT = "microrti.page";

/** The ticket of an address `#ticket=…`, taken off it at once: it must not stay in the history. */
function takeTicket() {
  const ticket = /^#ticket=(.+)$/.exec(location.hash)?.[1];
  if (ticket) history.replaceState(null, "", location.pathname + location.search);
  return ticket ?? null;
}

function keep({ token, role, expires_at: expires }) {
  Object.assign(door, { token, role: role ?? null, expires: expires ?? null });
  try {
    sessionStorage.setItem(KEPT, JSON.stringify({ token, role, expires_at: expires }));
  } catch {
    // No storage: the token stays in memory.
  }
}

function forgetToken() {
  Object.assign(door, { token: "", role: null, expires: null });
  try {
    sessionStorage.removeItem(KEPT);
  } catch {
    // Nothing was kept.
  }
}

function restoreToken() {
  try {
    const kept = JSON.parse(sessionStorage.getItem(KEPT) ?? "null");
    if (kept?.token) keep(kept);
  } catch {
    // Not ours, or no storage.
  }
}

async function exchange(ticket) {
  keep((await read("createPageToken", {}, { body: { ticket } })).data);
}

/** Tries again, for a minute at most, while the server says that it has too much to do. */
async function patiently(run) {
  for (const start = performance.now(); ;) {
    try {
      return await run();
    } catch (error) {
      if (error.status !== 429 || performance.now() - start > 60000) throw error;
    }
    await new Promise((done) => setTimeout(done, 1000));
  }
}

/**
 * Enters with a token that somebody typed. It is exchanged at once for one of the page, which ends with
 * the server or after some hours: the token of the settings does not stay in the browser.
 */
async function enter(token) {
  door.token = token;
  let ticket;
  try {
    ({ ticket } = (await read("createPageTicket", {})).data);
  } catch (error) {
    if (error.status !== 404) throw error;
    keep({ token });
    return;
  }
  await exchange(ticket);
}

/* ---------- Building elements ---------- */

const SVG = "http://www.w3.org/2000/svg";

// Whatever the way a text came: what is invisible, or changes the direction of what is around it.
const TRICKS = /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\p{DI}]/gu;

/** A text as it can be shown. */
const legible = (words) => String(words).slice(0, 20000).replace(TRICKS, escaped);

let lastDocument = { words: null, shown: "" };

/** The same for a document, which keeps its lines. */
function legibleLines(words) {
  if (lastDocument.words !== words) {
    const start = words.slice(0, 500000);
    const shown = start.replace(TRICKS, (mark) => (/[\t\r\n]/.test(mark) ? mark : escaped(mark)));
    const rest = words.length - start.length;
    lastDocument = { words, shown: rest ? `${shown}\n… and ${rest} characters more` : shown };
  }
  return lastDocument.shown;
}

function fill(node, kids) {
  for (const kid of kids.flat(Infinity)) {
    if (kid === null || kid === undefined || kid === false) continue;
    node.append(kid instanceof Node ? kid : legible(kid));
  }
  return node;
}

function build(node, rest) {
  const [first] = rest;
  const props = first && typeof first === "object" && !(first instanceof Node) && !Array.isArray(first);
  if (!props) return fill(node, rest);
  for (const [name, value] of Object.entries(first)) {
    if (value === null || value === undefined || value === false) continue;
    if (name === "style" || name.startsWith("on")) throw new Error(`against the policy of the page: ${name}`);
    const shown = name === "title" || name.startsWith("aria-") ? legible(value) : String(value);
    node.setAttribute(name, value === true ? "" : shown);
  }
  return fill(node, rest.slice(1));
}

/** h("p.quiet", { id: "x" }, "text", child…) */
function h(tag, ...rest) {
  const [name, ...classes] = tag.split(".");
  const node = document.createElement(name);
  if (classes.length) node.className = classes.join(" ");
  return build(node, rest);
}

/** The same for SVG. */
function g(tag, ...rest) {
  const [name, ...classes] = tag.split(".");
  const node = document.createElementNS(SVG, name);
  if (classes.length) node.setAttribute("class", classes.join(" "));
  return build(node, rest);
}

/** Makes `live` look like `fresh` and keeps its elements: focus, selection, what is typed or unfolded. */
function morph(live, fresh) {
  const folds = live.nodeName === "DETAILS" || live.nodeName === "DIALOG";
  for (const { name } of [...live.attributes]) {
    if (!fresh.hasAttribute(name) && !(name === "open" && folds)) live.removeAttribute(name);
  }
  for (const { name, value } of [...fresh.attributes]) {
    if (!(name === "open" && folds) && live.getAttribute(name) !== value) live.setAttribute(name, value);
  }
  const active = live === document.activeElement;
  if (live.nodeName === "SELECT" && active) return;
  if (live.nodeName === "INPUT" && (live.dataset.ui || live.dataset.query)) {
    if (live.type === "checkbox") live.checked = fresh.hasAttribute("checked");
    else if (!active) live.value = fresh.getAttribute("value") ?? "";
  }
  const picked = live.nodeName === "SELECT" ? fresh.value : null;
  const key = (node) => (node.nodeType === 1 ? node.getAttribute("data-key") : null);
  const keyed = new Map([...live.childNodes].filter(key).map((node) => [key(node), node]));
  let at = live.firstChild;
  for (const want of [...fresh.childNodes]) {
    const name = key(want);
    const match = name ? keyed.get(name) : at && !key(at) ? at : null;
    if (match && match.nodeName === want.nodeName) {
      keyed.delete(name);
      if (match === at) at = at.nextSibling;
      else live.insertBefore(match, at);
      if (match.nodeType === 1) morph(match, want);
      else if (match.data !== want.data) match.data = want.data;
    } else {
      live.insertBefore(want, at);
    }
  }
  while (at) {
    const next = at.nextSibling;
    at.remove();
    at = next;
  }
  if (picked !== null) live.value = picked;
}

/* ---------- What the page knows ---------- */

// net.state: start, nothing read yet; live; old, the server stopped answering; asked, it wants a token;
// blocked, it refuses the page whatever the token.
const net = { state: "start", since: 0, error: null, why: null, leaving: false, ticket: null, started: null };
const ui = { warnings: false, search: "", paused: null, changed: true, more: new Map(), diagnosis: null };
const cache = new Map(); // address → { data, error, at }
const wanted = new Map(); // address → { id, args, query, every }
const flows = new Map(); // address of a stream → what it gave
const source = new WeakMap(); // a record of a stream → the line it came in
const lacks = new Set(); // what this server does not know yet, being older than the page
const past = new Map(); // federation → how its logical times moved while the page was open
const notes = new Map(); // the place of an action → what came of it
let now = Date.now(); // the clock of the server: every age on the page is measured against it

const admin = () => door.role === "admin";

const failures = new Set();

/** What `run` makes; when it fails, what stands in its place: a defect takes nothing else with it. */
function safely(run, instead = () => null) {
  try {
    return run();
  } catch (error) {
    if (!failures.has(error.message)) console.error(error);
    failures.add(error.message);
    return instead();
  }
}

/** The data of an operation, read again every `every` seconds while a screen asks for it. */
function use(id, args, query, every = 1) {
  const where = address(id, args, query);
  wanted.set(where, { id, args, query, every: Math.min(every, wanted.get(where)?.every ?? Infinity) });
  return cache.get(where)?.data;
}

const problem = (id, args, query) => cache.get(address(id, args, query))?.error;
const known = (id, args, query) => cache.get(address(id, args, query))?.data;

/** The pages of a list that the reader asked for, `size` items each. */
function pages(id, args, query, every, size = 200) {
  const key = address(id, args, query);
  const first = { ...query, limit: size };
  const items = [];
  let cursor;
  let total;
  for (let left = ui.more.get(key) ?? 1; left > 0; left -= 1) {
    const page = use(id, args, { ...first, cursor }, every);
    if (!page) return { key, first, items, total, loading: true };
    items.push(...page.items);
    ({ total, next_cursor: cursor } = page);
    if (!cursor) break;
  }
  return { key, first, items, total, more: Boolean(cursor) };
}

function moreButton({ key, items, total, more, loading }) {
  if (!more && !(loading && items.length)) return null;
  return h(
    "p.more",
    h("button", { type: "button", "data-do": "more", "data-list": key, disabled: loading }, "Show more"),
    h("span.quiet", ` ${plain(items.length)} of ${plain(total ?? 0)}`),
  );
}

/** The records of a stream, newest first. It is open while a screen asks for it. */
function flow(id, args, query, { most = 400, resume = false } = {}) {
  const where = address(id, args, query);
  let entry = flows.get(where);
  if (!entry) {
    entry = {
      id,
      records: [],
      dropped: 0n,
      most,
      open: false,
      retry: 0,
      opened: now,
      last: null,
      stop: null,
    };
    flows.set(where, entry);
  }
  entry.used = true;
  const looked = !document.hidden || alerting();
  if (!entry.open && door.token && looked && performance.now() >= entry.retry) {
    run(entry, id, args, query, resume);
  }
  return entry;
}

async function run(entry, id, args, query, resume) {
  const stop = new AbortController();
  Object.assign(entry, { open: true, stop, opened: now });
  let fresh = !resume;
  const begun = entry.last !== null;
  const take = (record, line) => {
    if (line.length < 20000) source.set(record, line);
    if (record.kind === "dropped") {
      // What was lost before the page first asked is not missed.
      if (begun || entry.last !== null) entry.dropped += BigInt(record.count);
      return;
    }
    if (fresh) entry.records = [];
    fresh = false;
    entry.last = record.seq;
    entry.records.unshift(record);
    if (entry.records.length > entry.most) entry.records.length = entry.most;
  };
  // A trace starts with what the server still keeps of it, the other streams from now.
  const since = !resume ? {} : begun ? { since: entry.last } : id === "streamTrace" ? { since: 0 } : {};
  try {
    await listen(id, args, { query: { ...query, ...since }, signal: stop.signal, take });
    if (fresh) entry.records = [];
  } catch (error) {
    if (error.status === 401) shut("ended");
    if (error.status === 400 && query.values === false) lacks.add("values");
  }
  Object.assign(entry, { open: false, retry: stop.signal.aborted ? 0 : performance.now() + 2000 });
}

/** Closes the streams. They go on where they were, when a screen asks for them again. */
function closeFlows() {
  for (const entry of flows.values()) entry.stop?.abort();
}

/** Forgets everything the server said. */
function forget() {
  closeFlows();
  for (const store of [flows, cache, wanted, past, notes, ui.more, lacks]) store.clear();
  Object.assign(ui, { diagnosis: null, seen: undefined });
  net.leaving = false;
}

/** The server wants a token, or another one. */
function shut(why, error = null) {
  if (net.state === "asked") return;
  forgetToken();
  forget();
  closeQuestion();
  Object.assign(net, { state: "asked", why, error });
}

const BUDGET = 10; // requests a second, at most
const sent = []; // when the last ones were
let reading = false;
let again = false;
let dozed = 0;

async function tick() {
  // Nobody looks: nothing is read, but for the notifications somebody asked for. A ticket does not wait.
  if (document.hidden && !net.ticket) {
    if (!alerting() || performance.now() - dozed < 10000) return;
    dozed = performance.now();
  }
  if (reading) {
    again = true;
    return;
  }
  reading = true;
  try {
    if (net.ticket) await useTicket();
    if (!net.ticket && net.state !== "asked" && net.state !== "blocked") await readAll();
  } finally {
    reading = false;
  }
  render();
  if (again) {
    again = false;
    tick();
  }
}

/**
 * Exchanges the ticket the page was opened with. It is kept as long as the server does not answer, or has
 * too much to do: a ticket is good for a minute.
 */
async function useTicket() {
  net.busy = false;
  try {
    await exchange(net.ticket);
    Object.assign(net, { ticket: null, state: "start" });
  } catch (error) {
    if (error.status === undefined) {
      lose();
    } else if (error.status === 429 && performance.now() - net.ticketAt < 60000) {
      Object.assign(net, { busy: true, state: "start" });
    } else {
      net.ticket = null;
      shut("stale", error);
    }
  }
}

async function readAll() {
  for (let first = true; ; first = false) {
    while (sent.length && sent[0] < performance.now() - 1000) sent.shift();
    const left = BUDGET - sent.length;
    if (left <= 0) return;
    const due = [...wanted]
      .map(([where, want]) => ({ where, ...want, had: cache.get(where) }))
      .filter(
        ({ every, had }) =>
          !had ||
          (first &&
            performance.now() - had.at >= (had.error ? Math.max(every, 5) : every) * 1000 - 150 &&
            performance.now() - had.at >= 20 * (had.took ?? 0)), // what is long to read is read less often
      )
      .sort((a, b) => (a.had?.at ?? 0) - (b.had?.at ?? 0))
      .slice(0, left);
    if (!due.length) return;
    sent.push(...due.map(() => performance.now()));
    const answers = await Promise.allSettled(due.map(({ id, args, query }) => read(id, args, { query })));
    for (const [index, answer] of answers.entries()) {
      if (answer.status === "fulfilled") learn(due[index], answer.value);
      else if (!excuse(due[index], answer.reason)) return;
    }
    if (net.state === "old" || net.state === "start") net.state = "live";
    render();
  }
}

/** Keeps what the server answered. */
function learn({ where, id, args }, answer) {
  const data = answer.data ?? answer;
  cache.set(where, { data, at: performance.now(), took: answer.took });
  if (answer.as_of) now = Date.parse(answer.as_of);
  if (id === "getCaller") door.role = data.role;
  if (id === "getServer") {
    const other = net.started && net.started !== data.started_at;
    net.started = data.started_at;
    if (other) forget(); // another server took its place: its federations are not those
  }
  if (id === "getTime") safely(() => observe(args.federation, data.items, now));
  if (id === "getOverview") {
    for (const one of data.federations ?? [])
      if (one.time) safely(() => observe(one.federation.name, one.time, now));
  }
}

/** The server does not answer. */
function lose() {
  if (net.state !== "old") net.since = now;
  net.state = "old";
}

/** Keeps why the server did not give what was asked. Says whether reading on makes sense. */
function excuse({ where }, error) {
  if (error.status === undefined) {
    lose();
    return false;
  }
  if (error.status === 401) {
    shut(door.token ? "ended" : null);
    return false;
  }
  if (error.code === "origin_not_allowed" || error.code === "host_not_allowed") {
    Object.assign(net, { state: "blocked", error });
    return false;
  }
  if (error.status === 429) return false; // the next second will do
  cache.set(where, { error, at: performance.now() });
  return true;
}

/** Keeps how the logical times move: the API only tells where they are. */
function observe(federation, rows, at) {
  let entry = past.get(federation);
  const kind = typeof value(rows.find((row) => row.logical_time)?.logical_time);
  // Another time representation: it is another federation execution, of the same name.
  if (!entry || (kind !== "undefined" && entry.kind !== "undefined" && entry.kind !== kind))
    past.set(federation, (entry = { samples: [], moved: at, gaps: [], since: new Map(), last: "", kind }));
  if (kind !== "undefined") entry.kind = kind;
  const stamp = rows.map((row) => `${row.handle}:${text(row.logical_time)}`).join();
  if (stamp !== entry.last) {
    // How long it usually takes, when it was watched closely enough to tell.
    const watched = entry.samples.length > 1 && at - entry.samples.at(-1).at < 2500;
    if (watched) entry.gaps = [...entry.gaps, (at - entry.moved) / 1000].slice(-30);
    Object.assign(entry, { last: stamp, moved: at });
  }
  for (const row of rows) {
    const mark = `${row.state}${text(row.logical_time)}${text(row.request?.time)}`;
    if (entry.since.get(row.handle)?.mark !== mark) entry.since.set(row.handle, { mark, at });
  }
  if (entry.samples.at(-1)?.at === at) entry.samples.pop();
  entry.samples.push({ at, rows });
  if (entry.samples.length > 600) entry.samples.shift();
}

/* ---------- Logical time: a bigint for HLAinteger64Time, a number for HLAfloat64Time ---------- */

const value = (time) => {
  if (time === null || time === undefined) return undefined;
  return time.integer !== undefined ? BigInt(time.integer) : (time.float ?? undefined);
};

function text(time) {
  if (time === null || time === undefined) return "";
  if (time.integer !== undefined) return time.integer.length > 5 ? plain(time.integer) : time.integer;
  return time.float === null ? "not finite" : decimal(time.float, true);
}

const textOf = (time) => (typeof time === "bigint" ? text({ integer: String(time) }) : text({ float: time }));
const least = (items) =>
  items.reduce((low, item) => (low === undefined || item < low ? item : low), undefined);
const greatest = (items) =>
  items.reduce((high, item) => (high === undefined || item > high ? item : high), undefined);

/** A floating-point number as short as it can be without changing it, 32-bit ones included. */
function decimal(number, point = false) {
  if (!Number.isFinite(number)) return String(number);
  let shown = String(number);
  if (Math.fround(number) === number && shown.length > 8) {
    for (let digits = 1; digits <= 9; digits += 1) {
      const short = Number(number.toPrecision(digits));
      if (Math.fround(short) === number) {
        shown = String(short);
        break;
      }
    }
  }
  return point && /^-?\d+$/.test(shown) ? `${shown}.0` : shown;
}

/* ---------- Words ---------- */

const to = (...parts) => `#/${parts.map((part) => encodeURIComponent(unspelled(String(part)))).join("/")}`;

/** The same with choices: `to(…)?name=value`. */
function toChosen(where, choices) {
  const pairs = choices instanceof URLSearchParams ? [...choices] : Object.entries(choices);
  return `${where}?${new URLSearchParams(pairs.map(([name, one]) => [name, unspelled(String(one))]))}`;
}

const link = (where, ...kids) => h("a", { href: where }, ...kids);
const federateLink = (federation, row) =>
  link(to("federations", federation, "federates", row.handle), row.name || `federate ${row.handle}`);

/** A qualified name may break after its dots. */
const wrap = (name) =>
  name.split(".").map((part, index, all) => (index < all.length - 1 ? [`${part}.`, h("wbr")] : part));
const short = (name) => name.replace(/^HLA(object|interaction)Root\./, "");
const count = (n, one, many = `${one}s`) => `${n} ${String(n) === "1" ? one : many}`;
const plain = (digits) => String(digits).replace(/\B(?=(\d{3})+$)/g, "\u202f");
const spaced = (name) => name.replace(/_/g, " ");
const upper = (words) => words.charAt(0).toUpperCase() + words.slice(1);
const dash = () => h("span.quiet", "–");

function list(items) {
  const shown = items.length > 5 ? [...items.slice(0, 4), `${items.length - 4} others`] : items;
  return shown.map((item, index) => [index === 0 ? "" : index === shown.length - 1 ? " and " : ", ", item]);
}

function span(seconds) {
  const s = Math.max(0, seconds);
  const two = (n) => String(Math.floor(n)).padStart(2, "0");
  if (s < 10) return `${s.toFixed(1)} s`;
  if (s < 60) return `${Math.floor(s)} s`;
  if (s < 3600) return `${Math.floor(s / 60)} min ${two(s % 60)} s`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ${two((s % 3600) / 60)} min`;
  return `${Math.floor(s / 86400)} d ${Math.floor((s % 86400) / 3600)} h`;
}

const round = (seconds) => span(seconds).replace(/\.\d/, "");
const sinceThen = (iso) => (now - Date.parse(iso)) / 1000;
const ago = (iso) => (sinceThen(iso) < 2 ? "just now" : `${round(sinceThen(iso))} ago`);

function clock(iso) {
  const date = new Date(iso);
  const time = date.toLocaleTimeString("en-GB");
  const today = date.toDateString() === new Date(now).toDateString();
  return today ? time : `${date.toLocaleDateString("en-CA")} ${time}`;
}

const REQUESTS = {
  tar: "Time Advance Request",
  tara: "Time Advance Request Available",
  nmr: "Next Message Request",
  nmra: "Next Message Request Available",
  fqr: "Flush Queue Request",
};

const SHAPES = {
  ok: "M4 2.5 13.5 8 4 13.5Z",
  idle: "M2 7h12v2H2Z",
  wait: "M3 2h4v12H3ZM9 2h4v12H9Z",
  bad: "M3.8 1.7 8 5.9l4.2-4.2 2.1 2.1L10.1 8l4.2 4.2-2.1 2.1L8 10.1l-4.2 4.2-2.1-2.1L5.9 8 1.7 3.8Z",
  warn: "M8 1 15.5 14.5H.5ZM7.1 5.5v5h1.8v-5ZM7.1 11.5v1.8h1.8v-1.8Z",
};

function icon(tone, shape = tone, label = null) {
  const says = label ? { role: "img", "aria-label": label } : { "aria-hidden": "true" };
  const path = g("path", { d: SHAPES[shape], "fill-rule": "evenodd" });
  return g(`svg.icon.${tone}`, { viewBox: "0 0 16 16", ...says }, path);
}

/* ---------- Events ---------- */

/** How the server ends a name it cuts or marks: `…#` and 32 hexadecimal digits of the SHA-256 of the name. */
const MARKED = /…#([0-9a-f]{32})$/;
const LONGEST_NAME = 1024; // octets of a name that the server shows whole
const fingerprints = new Map(); // a name the server does not show whole → its fingerprint, once known

/**
 * The fingerprint the server gives the whole name `whole`, `undefined` when it shows that name whole, `null`
 * while it is not known: the browser computes it once (`crypto.subtle`, which a page served over HTTP to
 * another host than this one does not have), and the page is drawn again then.
 */
function fingerprintOf(whole) {
  if (fingerprints.has(whole)) return fingerprints.get(whole);
  const octets = new TextEncoder().encode(whole);
  if (octets.length <= LONGEST_NAME && !MARKED.test(whole)) return undefined;
  fingerprints.set(whole, null);
  if (fingerprints.size > 64) fingerprints.delete(fingerprints.keys().next().value);
  globalThis.crypto?.subtle?.digest("SHA-256", octets).then(
    (digest) => {
      const hex = [...new Uint8Array(digest).slice(0, 16)].map((octet) => octet.toString(16).padStart(2, "0"));
      if (fingerprints.get(whole) !== null) return;
      fingerprints.set(whole, hex.join(""));
      render();
    },
    () => {},
  );
  return null;
}

/**
 * Whether an event is about the federation execution `name`. The server shows a name whole, or, when it is
 * longer than 1 KiB or ends as a cut name does, its start, `…#` and a fingerprint of the whole name
 * (`text.rs`). The page compares the fingerprint when the browser can compute it, and only the start
 * otherwise: then the events of two federation executions whose names begin with the same kibibyte are
 * both shown for each. The events that the API selects by name are told apart in every case.
 */
function about(told, name) {
  if (typeof told !== "string" || typeof name !== "string") return false;
  const [shown, whole] = [real(told), real(name)];
  const fingerprint = fingerprintOf(whole);
  if (fingerprint === undefined) return shown === whole;
  const cut = MARKED.exec(shown);
  if (cut === null || !whole.startsWith(shown.slice(0, cut.index))) return false;
  return fingerprint === null || fingerprint === cut[1];
}

/** The events of a filter of the API, newest first: those kept, and those that came since. */
function events(query, match = () => true) {
  const kept = use("listEvents", {}, query, 60)?.items ?? [];
  const live = flow("streamEvents", {}, {}, { resume: true }).records;
  const seen = new Set();
  return [...live, ...kept].filter((event) => !seen.has(event.seq) && seen.add(event.seq) && match(event));
}

const grave = (event) => event.level === "error" || /_lost$/.test(event.kind);

function eventMark(event) {
  if (event.level === "info") return h("span");
  return icon(grave(event) ? "bad" : "wait", grave(event) ? "bad" : "warn", event.level);
}

/** The start of a message, where there is little room for it; its own screen has more. */
const brief = (words) => (words.length > 300 ? `${words.slice(0, SHORT)}…` : words);

function eventWords(event, named = true) {
  const { federation, federate, message, host, level } = event;
  const told = named && federation && federate?.handle !== undefined && !message.includes(federate.name);
  if (told) return [federateLink(federation, federate), ": ", brief(message)];
  // What happens before a federate joins has no name: only the machine it comes from.
  return [
    upper(brief(message)),
    host && !federate && level !== "info" ? h("span.quiet", ` (from ${host})`) : null,
  ];
}

const eventLine = (event, named) =>
  h(
    "li",
    { "data-key": `e${event.seq}` },
    h("time", { datetime: event.time }, link(to("events", event.seq), clock(event.time))),
    eventMark(event),
    h("span", eventWords(event, named)),
  );

/** The events beside a screen, limited to what it shows. */
function rail(title, query, match, named = true) {
  const level = ui.warnings ? "warn" : undefined;
  const shown = events(
    { ...query, level, limit: 80 },
    (event) => match(event) && (!ui.warnings || event.level !== "info"),
  );
  const error = problem("listEvents", {}, { ...query, level, limit: 80 });
  const unread = error ? `They cannot be read: ${error.message}.` : null;
  return h(
    "aside.rail",
    { "aria-label": "Events" },
    h(
      "div.inner",
      { tabindex: 0 },
      h(
        "div.railhead",
        h("h2", title),
        h(
          "label.check",
          h("input", { type: "checkbox", "data-ui": "warnings", checked: ui.warnings }),
          "Warnings only",
        ),
      ),
      shown.length
        ? h(
            "ul.events",
            shown.slice(0, 80).map((event) => eventLine(event, named)),
          )
        : h("p.empty", unread ?? (ui.warnings ? "No warning." : "Nothing has happened yet.")),
      h("p.more", link(toChosen("#/server/log", query), "All of them, with filters")),
    ),
  );
}

/* ---------- A federation execution, as the page sees it ---------- */

const overviewOf = (name) =>
  use("getOverview", {}, {}, 5)?.federations?.find((one) => one.federation.name === name);

/**
 * What is known of a federation execution: from the overview alone, or `close`, with what its own screens
 * read of it.
 */
function model(name, close = false) {
  const at = { federation: name };
  const seen = overviewOf(name);
  const rows = close ? use("getTime", at, ALL)?.items : seen?.time;
  if (!rows) return undefined;
  const points = (close ? use("listSyncPoints", at, ALL)?.items : seen?.sync_points) ?? [];
  const info = close ? use("getFederation", at, {}, 2) : undefined;
  const sessions = close ? (use("listSessions", {}, { federation: name, ...ALL }, 2)?.items ?? []) : [];
  const session = new Map();
  for (const one of sessions) if (one.federate) session.set(one.federate.handle, one);
  const by = new Map(rows.map((row) => [row.handle, row]));
  const silent = rows.filter((row) => ["inactive", "resuming"].includes(session.get(row.handle)?.state));
  const timed = rows.filter((row) => row.regulating || row.constrained);
  const front = least(
    timed
      .filter((row) => row.constrained)
      .map((row) => value(row.galt))
      .filter((time) => time !== undefined),
  );
  const entry = past.get(name);
  const since = new Map(
    rows.map((row) => [
      row.handle,
      row.state_since ? Date.parse(row.state_since) : (entry?.since.get(row.handle)?.at ?? now),
    ]),
  );
  const waiting = timed.filter((row) => row.state === "advancing" && row.constrained);
  const moved = greatest(timed.map((row) => since.get(row.handle))) ?? now;
  const still = Math.max(0, (now - moved) / 1000);
  const usual = entry?.gaps.length ? [...entry.gaps].sort((a, b) => a - b)[entry.gaps.length >> 1] : 1;
  const held = waiting.length > 0 && still >= Math.min(30, Math.max(5, 4 * usual));
  const lost = close ? (use("listLostFederates", at, ALL, 5)?.items ?? []) : lostLately(name);
  const back = new Set(rows.map((row) => row.name));
  const gone = lost.filter((one) => !back.has(one.name) && sinceThen(one.lost_at) < 3600);
  const save = info?.save?.in_progress ?? seen?.save;
  const restore = info?.restore?.in_progress ?? seen?.restore;
  const holders = blockers(waiting, by);
  return {
    name,
    rows,
    points,
    info,
    session,
    by,
    silent,
    timed,
    front,
    waiting,
    still,
    held,
    holders,
    since,
    entry,
    gone,
    save,
    restore,
  };
}

/** Who the federates that wait are waiting for, in the end: behind a federate that waits too, the next. */
function blockers(waiting, by) {
  const waits = new Set(waiting.map((row) => row.handle));
  const roots = new Set();
  const seen = new Set();
  const follow = (handle) => {
    if (seen.has(handle)) return;
    seen.add(handle);
    if (!waits.has(handle)) roots.add(handle);
    else for (const next of by.get(handle).held_by ?? []) follow(next);
  };
  for (const row of waiting) follow(row.handle);
  return [...roots].map((handle) => by.get(handle)).filter(Boolean);
}

/** The federates lost lately, from the events. */
const lostLately = (name) =>
  events(
    { ...ALL, limit: 200 },
    (event) => event.kind === "federate_lost" && about(event.federation, name),
  ).map((event) => ({ ...event.federate, lost_at: event.time, cause: event.details?.federate_lost?.cause }));

/** How fast the lowest logical time moved over the last ten seconds, per second of wall clock. */
function pace(m) {
  const samples = m.entry?.samples.filter((sample) => sample.at >= now - 10000) ?? [];
  if (samples.length < 3) return undefined;
  const low = ({ rows }) =>
    least(rows.filter((row) => row.regulating || row.constrained).map((row) => value(row.logical_time)));
  const [from, until] = [samples[0], samples.at(-1)];
  const [a, b] = [low(from), low(until)];
  if (a === undefined || b === undefined || typeof a !== typeof b) return undefined;
  const speed = Number(b - a) / ((until.at - from.at) / 1000);
  return Number.isFinite(speed) ? speed : undefined;
}

/* ---------- Verdicts: what a screen says first ---------- */

const lostWords = (one) => `${upper(one.cause ?? "the RTI lost it")}.`;

/** { tone, title, why, also: [{ tone, what }], brief }, for a federation execution. */
function verdict(m) {
  const also = [];
  const name = (row) => federateLink(m.name, row);
  const fresh = m.gone.filter((one) => sinceThen(one.lost_at) < 300);
  for (const one of fresh)
    also.push({
      tone: "bad",
      lost: one,
      what: [one.name, ` was lost ${ago(one.lost_at)}. `, lostWords(one)],
    });
  const open = m.points.filter((point) => point.state !== "synchronized");
  const quiet = (row) => {
    const session = m.session.get(row.handle);
    return [
      name(row),
      ` has sent nothing since ${clock(session.last_activity_at)}: its session is ${session.state}. `,
    ];
  };
  for (const row of m.silent)
    if (!(m.held && m.holders.includes(row))) also.push({ tone: "wait", what: quiet(row) });
  if (!m.rows.length)
    return {
      tone: fresh.length ? "bad" : "idle",
      title: "No federate is joined",
      brief: "no federate",
      also,
    };
  if (m.save || m.restore) return saving(m, also);
  const moving = m.timed.length > 0 && m.still < 5;
  if (open.length && !moving && !m.held) {
    const [first, ...others] = open;
    for (const point of others) also.push({ tone: "wait", what: [point.label, ": ", waitsAt(m, point)] });
    return {
      tone: "wait",
      title: ["Waiting at synchronization point ", first.label],
      why: waitsAt(m, first),
      brief: `waiting at ${first.label}`,
      also,
    };
  }
  for (const point of open)
    also.push({ tone: "wait", what: ["Synchronization point ", point.label, ". ", waitsAt(m, point)] });
  if (m.held) return heldBack(m, also, quiet);
  if (fresh.length && sinceThen(fresh[0].lost_at) < 60) {
    const [one] = fresh;
    return {
      tone: "bad",
      proper: true,
      title: `${one.name} is lost`,
      why: [`${upper(ago(one.lost_at))}. `, lostWords(one), " ", m.timed.length ? going(m) : ""],
      brief: `${one.name} lost`,
      also: also.filter((line) => line.lost !== one),
    };
  }
  if (m.timed.length) {
    const speed = pace(m);
    const title = speed === undefined || speed > 0 ? "Advancing" : "Logical time is not moving";
    return { tone: m.silent.length ? "wait" : "ok", title, why: going(m), brief: "advancing", also };
  }
  return {
    tone: m.silent.length ? "wait" : "ok",
    title: `${count(m.rows.length, "federate")} joined`,
    why: "No federate uses time management.",
    brief: "running",
    also,
  };
}

function waitsAt(m, point) {
  const pending = point.pending.map((handle) => federateLink(m.name, m.by.get(handle) ?? { handle }));
  return [
    "Waiting for ",
    list(pending),
    `. ${point.achieved.length} of ${point.members.length} federates have achieved it.`,
  ];
}

function heldBack(m, also, quiet) {
  const name = (row) => federateLink(m.name, row);
  const [holder] = m.holders;
  if (!holder) {
    return {
      tone: "wait",
      title: `Logical time has stood still for ${round(m.still)}`,
      why: m.waiting.some((row) => row.galt)
        ? "The federates that ask to advance wait for each other."
        : UNREGULATED,
      brief: "time stands still",
      also,
    };
  }
  const behind = m.waiting.filter((row) => !m.holders.includes(row));
  const asleep = m.silent.find((row) => m.holders.includes(row));
  const asked =
    m.holders.length > 1
      ? "They have not asked to advance. "
      : [name(holder), ` was granted ${text(holder.logical_time)} and has not asked to advance since. `];
  return {
    tone: "wait",
    title: ["Held back by ", list(m.holders.map(name)), `, for ${round(m.still)}`],
    why: [
      asleep ? quiet(asleep) : asked,
      list(behind.map(name)),
      behind.length > 1 ? " wait" : " waits",
      m.front === undefined ? "." : ` at ${textOf(m.front)}, the lowest GALT.`,
    ],
    brief: `held back by ${holder.name}`,
    also,
  };
}

function saving(m, also) {
  const doing = m.restore ?? m.save;
  const word = m.restore ? "restore" : "save";
  const pending = (doing.unfinished ?? []).map((handle) =>
    federateLink(m.name, m.by.get(handle) ?? { handle }),
  );
  const why =
    doing.state === "failing"
      ? `It is failing: ${spaced(doing.failure ?? "no reason is known")}.`
      : [
          pending.length ? ["Waiting for ", list(pending), ". "] : null,
          "The federates exchange nothing until it ends.",
        ];
  return {
    tone: doing.state === "failing" ? "bad" : "wait",
    brief: `${word} in progress`,
    why,
    also,
    title: [
      `Federation ${word} `,
      doing.label,
      ` in progress${doing.since ? `, for ${round(sinceThen(doing.since))}` : ""}`,
    ],
  };
}

// Without the Non-Regulated Grant switch, which is off unless the FDD sets it (8.1.6).
const UNREGULATED =
  "No other federate is time-regulating: the GALT is undefined, and no federate that waits is granted a time (8.1.6).";

/** A sentence on the pace of logical time. */
function going(m) {
  const speed = pace(m);
  if (speed === undefined) return "Measuring the pace of logical time.";
  if (speed <= 0)
    return `Logical time has not moved for ${round(m.still)}, and no federate waits for a grant.`;
  const shown = speed >= 10 ? Math.round(speed) : speed >= 1 ? speed.toFixed(1) : speed.toPrecision(2);
  return `Logical time moves ${shown} per second of wall clock.`;
}

function verdictBox({ tone, title, why, also = [] }, level = "h2") {
  return h(
    `div.verdict.${tone}`,
    { "data-key": "verdict" },
    icon(tone),
    h(`${level}.say`, title),
    why ? h("p.why", why) : null,
    also.map((line) =>
      h("p.also", icon(line.tone, line.tone === "wait" ? "warn" : line.tone), h("span", line.what)),
    ),
  );
}

/* ---------- The graph of logical time ---------- */

/** The scale all the lanes share. The federates far ahead of the others go off its right end. */
function scale(m) {
  const times = (row, ...fields) =>
    fields
      .map((field) => value(field === "request" ? row.request?.time : row[field]))
      .filter((time) => time !== undefined);
  const heart = (rows) =>
    rows.filter((row) => row.constrained).flatMap((row) => times(row, "logical_time", "request", "galt"));
  let core = heart(m.rows);
  if (!core.length) core = m.timed.flatMap((row) => times(row, "logical_time"));
  if (!core.length) return undefined;
  const base = least(core);
  const exact = typeof base === "bigint";
  const away = (time) => (typeof time === typeof base ? Number(time - base) : Infinity);
  // As wide as the widest of the last twenty seconds: the scale glides, it does not jump.
  const widths = (m.entry?.samples.filter((sample) => sample.at >= now - 20000) ?? []).map((sample) => {
    const then = heart(sample.rows).filter((time) => typeof time === typeof base);
    return then.length ? Number(greatest(then) - least(then)) : 0;
  });
  let high = Math.max(...core.map(away).filter(Number.isFinite), ...widths);
  const others = m.timed
    .flatMap((row) => {
      const ahead = row.lookahead && row.logical_time ? [value(row.logical_time) + value(row.lookahead)] : [];
      return [...times(row, "logical_time", "galt", "lits"), ...ahead];
    })
    .map(away)
    .filter(Number.isFinite)
    .sort((a, b) => a - b);
  const reach = high > 0 ? high * 1.6 : Infinity;
  for (const time of others) if (time <= reach) high = Math.max(high, time);
  if (!(high > 0)) high = 1;
  // Large floating-point numbers are far from one another, and so are the ticks.
  if (!exact) high = Math.max(high, Math.abs(base) * 2 ** -48, 2 ** -1000);
  if (!Number.isFinite(high)) return undefined;
  const power = 10 ** Math.floor(Math.log10(high / 4));
  let step = [1, 2, 5, 10].map((k) => k * power).find((size) => high / size <= 5) ?? high;
  if (exact) step = Math.max(1, Math.round(step));
  const wide = exact ? BigInt(step) : step;
  const floor = exact ? base - (((base % wide) + wide) % wide) : Math.floor(base / step + 1e-9) * step;
  const low = away(floor);
  const steps = Math.max(1, Math.min(8, Math.ceil((high - low) / step + 0.15)));
  // As many digits as it takes to tell two ticks apart.
  const digits = exact ? 0 : Math.ceil(Math.log10((Math.abs(base) + high) / step)) + 3;
  const ticks = Array.from({ length: steps + 1 }, (_, k) =>
    exact
      ? floor + BigInt(k) * wide
      : Number((floor + k * step).toPrecision(Math.max(3, Math.min(17, digits)))),
  );
  const end = low + steps * step;
  if (!exact && ![low, end, ...ticks].every(Number.isFinite)) return undefined;
  return {
    ticks,
    at: (time) => 2 + ((away(time) - low) / (end - low)) * 95,
    out: (time) => away(time) > end + 1e-9,
  };
}

const pct = (x) => `${x.toFixed(3)}%`;

/** Shapes drawn around a point of the middle line. */
const mark = (x, ...shapes) => g("svg", { x: pct(x), y: "50%", overflow: "visible" }, ...shapes);

function lane(m, row, axis) {
  const t = value(row.logical_time);
  const ahead = value(row.lookahead);
  const asked = row.state === "advancing" ? value(row.request?.time) : undefined;
  const galt = value(row.galt);
  const lits = value(row.lits);
  const x = (time) => Math.max(0, Math.min(axis.at(time), 99)) || 0;
  const upright = (kind, time) => g(kind, { x1: pct(x(time)), x2: pct(x(time)), y1: 0, y2: "100%" });
  const parts = [];
  if (m.front !== undefined)
    parts.push(g("rect.k-shut", { x: pct(x(m.front)), y: 0, width: pct(100 - x(m.front)), height: "100%" }));
  for (const tick of axis.ticks) parts.push(upright("line.k-tick", tick));
  if (t !== undefined && axis.out(t)) {
    const label = g("text", { x: -16, y: 4.5, "text-anchor": "end" }, text(row.logical_time));
    parts.push(mark(99, g("path.k-far", { d: "M-10 -5 0 0 -10 5Z" }), label));
  } else if (t !== undefined) {
    const flat = [];
    if (ahead !== undefined) {
      const end = t + ahead;
      flat.push(
        g("rect.k-band", { x: pct(x(t)), y: -5, width: pct(Math.max(0, x(end) - x(t))), height: 10 }),
      );
      if (!axis.out(end)) flat.push(g("line.k-edge", { x1: pct(x(end)), x2: pct(x(end)), y1: -7, y2: 7 }));
    }
    if (asked !== undefined) flat.push(g("line.k-road", { x1: pct(x(t)), x2: pct(x(asked)), y1: 0, y2: 0 }));
    parts.push(g("svg", { y: "50%", overflow: "visible" }, flat));
  }
  if (m.front !== undefined) parts.push(upright(`line.k-front${m.held ? ".held" : ""}`, m.front));
  if (galt !== undefined && !axis.out(galt))
    parts.push(mark(x(galt), g("path.k-galt", { d: "M-5 -11H0V11H-5" })));
  if (lits !== undefined && !axis.out(lits))
    parts.push(mark(x(lits), g("path.k-lits", { d: "M0 -4.5 4.5 0 0 4.5 -4.5 0Z" })));
  if (t !== undefined && !axis.out(t)) {
    if (asked !== undefined) parts.push(mark(x(asked), g("circle.k-ask", { r: 5 })));
    parts.push(mark(x(t), g("circle.k-now", { r: 6.5 })));
  }
  const says = [
    `${row.name}: logical time ${text(row.logical_time)}`,
    asked !== undefined
      ? `asks for ${text(row.request.time)}, ${REQUESTS[row.request.kind] ?? row.request.kind}`
      : null,
    `lookahead ${row.lookahead ? text(row.lookahead) : "none, not regulating"}`,
    `GALT ${row.galt ? text(row.galt) : "undefined"}`,
    `LITS ${row.lits ? text(row.lits) : "undefined"}`,
  ].filter(Boolean);
  return g("svg", { role: "img", "aria-label": says.join(", "), "data-tip": JSON.stringify(says) }, parts);
}

/** From one time to another, without the noise of the subtraction. */
const since = (time, first) =>
  typeof time === "bigint" ? time - first : Number((time - first).toPrecision(6));

function ruler(m, axis) {
  const parts = [];
  // Long times: the first one in full, the others from it.
  const [first] = axis.ticks;
  const full = textOf(first);
  const long = full.length > 9;
  const room = long ? (full.length * 7.5 + 24) / 3.8 : 0;
  const every = long ? 1 : Math.max(1, Math.ceil((full.length * 7.5 + 12) / (350 / (axis.ticks.length - 1))));
  axis.ticks.forEach((tick, index) => {
    const x = axis.at(tick);
    if (index % every || (index && x < room)) return;
    const anchor = x < 6 ? "start" : x > 94 ? "end" : "middle";
    parts.push(
      g("line.k-tick", { x1: pct(x), x2: pct(x), y1: 36, y2: 40 }),
      g(
        index % 2 ? "text.odd" : "text",
        { x: pct(x), y: 33, "text-anchor": anchor },
        long && index ? `+${textOf(since(tick, first))}` : textOf(tick),
      ),
    );
  });
  if (m.front !== undefined) {
    const x = Math.min(axis.at(m.front), 99);
    const anchor = x < 20 ? "start" : x > 80 ? "end" : "middle";
    parts.push(
      g("text.strong", { x: pct(x), y: 13, "text-anchor": anchor }, `Lowest GALT ${textOf(m.front)}`),
    );
  }
  return g("svg", { "aria-hidden": "true" }, parts);
}

/** Times too long for a column: the GALT, the LITS and the time asked for are then given from the logical time. */
const lengthy = (m) => m.timed.some((row) => text(row.logical_time).length > 9);

function apart(row, time) {
  const [until, from] = [value(time), value(row.logical_time)];
  if (until === undefined || typeof until !== typeof from) return text(time);
  const gap = until - from;
  return h("span", { title: text(time) }, gap < 0 ? "" : "+", textOf(gap));
}

function laneState(m, row) {
  const session = m.session.get(row.handle);
  if (session?.state && session.state !== "active") {
    return [
      h("span.tag.tone-wait", icon("wait", "warn"), "No contact"),
      h("small", `session ${session.state}`),
    ];
  }
  const waited = `, ${round((now - m.since.get(row.handle)) / 1000)}`;
  if (row.state === "advancing") {
    const slow = m.held && !m.holders.includes(row);
    const kind = row.request?.kind ?? "";
    return [
      "Advancing",
      h(
        slow ? "small.tone-wait" : "small",
        h("abbr", { title: REQUESTS[kind] }, kind.toUpperCase()),
        " to ",
        row.request && lengthy(m) ? apart(row, row.request.time) : text(row.request?.time),
        slow ? waited : "",
      ),
    ];
  }
  if (!row.regulating && !row.constrained) {
    const enabling = row.regulation_pending || row.constrained_pending;
    return enabling ? ["Enabling", h("small", "time management")] : h("span.quiet", "Not time-managed");
  }
  if (m.held && m.holders.includes(row)) {
    return [h("span.tag.tone-wait", icon("wait"), "Holds back"), h("small.tone-wait", `granted${waited}`)];
  }
  const roles = ["regulating", "constrained"].filter((role) => row[role]);
  return [
    "Granted",
    h(
      "small",
      roles.map((role, index) => [index ? ", " : "", h("span", { title: TERMS[role] }, role)]),
    ),
  ];
}

/** The federates and their logical times, on one scale. */
function lanes(m, rows = m.rows, ghosts = m.gone) {
  const axis = safely(() => scale(m));
  const long = lengthy(m);
  const types = new Map((m.info?.federates ?? []).map((one) => [one.handle, one.type]));
  const number = (time, from) => (!time ? dash() : long && from ? apart(from, time) : text(time));
  const federate = (row) => {
    const timed = row.regulating || row.constrained;
    const type = types.get(row.handle);
    return h(
      "tr",
      { "data-key": `f${row.handle}` },
      h("td.c-name", federateLink(m.name, row), type && type !== row.name ? h("small", type) : null),
      h("td.c-state", laneState(m, row)),
      h("td.num", timed ? number(row.logical_time) : dash()),
      h("td.num", number(row.lookahead)),
      h("td.num", timed ? number(row.galt, row) : dash()),
      h("td.num", timed ? number(row.lits, row) : dash()),
      h("td.plot", axis && timed ? safely(() => lane(m, row, axis)) : null),
      timed
        ? h(
            "td.nums.quiet",
            "Time ",
            number(row.logical_time),
            ", lookahead ",
            number(row.lookahead),
            ", GALT ",
            number(row.galt, row),
            ", LITS ",
            number(row.lits, row),
          )
        : null,
    );
  };
  const ghost = (one) =>
    h(
      "tr.gone",
      { "data-key": `g${one.handle}` },
      h("td.c-name", federateLink(m.name, one), h("small", one.type)),
      h(
        "td.lost",
        { colspan: 6 },
        h("span.tag.tone-bad", icon("bad"), `Lost ${ago(one.lost_at)}`),
        h("small", one.cause),
      ),
    );
  return [
    h(
      "table.lanes",
      h(
        "thead",
        h(
          "tr",
          h("th.c-name", "Federate"),
          h("th.c-state", "State"),
          h(long ? "th.num.c-long" : "th.num.c-num", "Time"),
          h("th.num.c-num.c-wide", term("Lookahead")),
          h("th.num.c-num", term("GALT")),
          h("th.num.c-num", term("LITS")),
          h("th.plot", (axis && safely(() => ruler(m, axis))) ?? "Logical time"),
        ),
      ),
      h("tbody", rows.map(federate), ghosts.slice(0, 5).map(ghost)),
    ),
    axis ? safely(() => legend(long)) : null,
  ];
}

const key = (label, ...shapes) => h("li", g("svg", { "aria-hidden": "true" }, shapes), label);

const legend = (long) =>
  h(
    "ul.legend",
    key("Logical time", g("circle.k-now", { cx: 13, cy: 8, r: 6.5 })),
    key(
      "Lookahead",
      g("rect.k-band", { x: 0, y: 3, width: 25, height: 10 }),
      g("line.k-edge", { x1: 25, x2: 25, y1: 1, y2: 15 }),
    ),
    key(
      "Time asked for",
      g("line.k-road", { x1: 0, x2: 14, y1: 8, y2: 8 }),
      g("circle.k-ask", { cx: 18, cy: 8, r: 5 }),
    ),
    key("GALT", g("path.k-galt", { d: "M12 0H17V16H12" })),
    key("LITS", g("path.k-lits", { d: "M13 3.5 17.5 8 13 12.5 8.5 8Z" })),
    key(
      "Beyond the lowest GALT: no grant yet",
      g("rect.k-shut", { x: 0, y: 0, width: 26, height: 16 }),
      g("line.k-front", { x1: 0, x2: 0, y1: 0, y2: 16 }),
    ),
    long
      ? h("li", "GALT, LITS and the time asked for are counted from the logical time of the federate.")
      : null,
  );

/** The federates, when none uses time management. */
function roster(m) {
  const about = new Map((m.info?.federates ?? []).map((one) => [one.handle, one]));
  const open = m.points.filter((point) => point.state !== "synchronized");
  const at = (row) => {
    const point = open.find((one) => one.members.includes(row.handle));
    if (!point) return "Joined";
    return point.pending.includes(row.handle)
      ? h("span.tag.tone-wait", icon("wait"), `Not yet at ${point.label}`)
      : `Achieved ${point.label}`;
  };
  return h(
    "table.stack",
    h(
      "thead",
      h(
        "tr",
        ["Federate", "Type", "State", "Address", "Transport", "Last message"].map((name) => h("th", name)),
      ),
    ),
    h(
      "tbody",
      m.rows.map((row) =>
        h(
          "tr",
          { "data-key": `f${row.handle}` },
          h("td", federateLink(m.name, row)),
          h("td", { "data-l": "Type" }, about.get(row.handle)?.type ?? dash()),
          h("td", { "data-l": "State" }, at(row)),
          h(
            "td",
            { "data-l": "Address" },
            m.session.get(row.handle)?.peer ?? about.get(row.handle)?.host ?? dash(),
          ),
          h("td", { "data-l": "Transport" }, about.get(row.handle)?.transport ?? dash()),
          h("td.nowrap", { "data-l": "Last message" }, contact(m.session.get(row.handle))),
        ),
      ),
      m.gone
        .slice(0, 5)
        .map((one) =>
          h(
            "tr.gone",
            { "data-key": `g${one.handle}` },
            h("td", federateLink(m.name, one)),
            h("td", { "data-l": "Type" }, one.type),
            h(
              "td",
              { colspan: 4, "data-l": "State" },
              h("span.tag.tone-bad", icon("bad"), `Lost ${ago(one.lost_at)}. ${lostWords(one)}`),
            ),
          ),
        ),
    ),
  );
}

/* ---------- Logical time against wall clock, over the two minutes the page has seen ---------- */

const SPAN = 120;
const recent = (m) => m.entry?.samples.filter((sample) => sample.at >= now - SPAN * 1000) ?? [];
const constrained = (rows) => rows.filter((row) => row.constrained && row.logical_time);
const lowest = (rows) => least(constrained(rows).map((row) => value(row.logical_time)));

const along = (at) => (((at - (now - SPAN * 1000)) / (SPAN * 1000)) * 1000).toFixed(1);
const upTo = (time, low, range) =>
  (97 - Math.min(1, Math.max(0, Number(time - low) / range || 0)) * 94).toFixed(1);

/** The path of the time that `pick` takes in each sample, on a scale of 1000 by 100. */
function curve(samples, pick, low, range) {
  const x = along;
  const y = (time) => upTo(time, low, range);
  return samples
    .map((sample) => ({ at: sample.at, time: pick(sample.rows) }))
    .filter(({ time }) => time !== undefined)
    .map(({ at, time }, index, all) => {
      // Nothing is known of the time when the page was not looked at.
      const watched = index > 0 && at - all[index - 1].at < 8000;
      return watched ? `H${x(at)}V${y(time)}` : `M${x(at)} ${y(time)}`;
    })
    .join("");
}

/** The end of the curve, where time stands still. */
function plateau(m, samples, low, range) {
  const time = m.held ? lowest(samples.at(-1).rows) : undefined;
  if (time === undefined) return null;
  const from = Math.max(samples[0].at, now - m.still * 1000);
  return g("path.held", { "data-key": "held", d: `M${along(from)} ${upTo(time, low, range)}H1000` });
}

const plot = (label, ...paths) =>
  g(
    "svg",
    { viewBox: "0 0 1000 100", preserveAspectRatio: "none", role: "img", "aria-label": label },
    ...paths,
  );

/** A federation in one line: its lowest logical time, and how it got there. */
function spark(m) {
  const samples = recent(m);
  const times = samples.map((sample) => lowest(sample.rows)).filter((time) => time !== undefined);
  if (!times.length || !m.timed.length) return h("span.quiet", "Not time-managed");
  const [low, high] = [least(times), greatest(times)];
  const range = Math.min(Number.MAX_VALUE, Number(high - low)) || 1;
  return h(
    "div.spark",
    h("span", textOf(times.at(-1))),
    plot(
      `From ${textOf(low)} to ${textOf(high)} over the last two minutes`,
      g("path.main", { d: curve(samples, lowest, low, range) }),
      plateau(m, samples, low, range),
    ),
  );
}

function progress(m) {
  const samples = recent(m);
  const all = samples.flatMap((sample) => constrained(sample.rows).map((row) => value(row.logical_time)));
  if (!all.length) return h("p.empty", "No federate is time-constrained.");
  const [low, high] = [least(all), greatest(all)];
  const range = Math.min(Number.MAX_VALUE, Number(high - low)) || 1;
  const handles = [
    ...new Set(samples.flatMap((sample) => constrained(sample.rows).map((row) => row.handle))),
  ];
  const of = (handle) => (rows) =>
    value(constrained(rows).find((row) => row.handle === handle)?.logical_time);
  return h(
    "div.chart",
    { "data-chart": m.name },
    plot(
      `Logical time over the last two minutes, from ${textOf(low)} to ${textOf(high)}`,
      g("line.grid", { x1: 500, x2: 500, y1: 0, y2: 100 }),
      handles.map((handle) =>
        g("path", { "data-key": `p${handle}`, d: curve(samples, of(handle), low, range) }),
      ),
      g("path.main", { "data-key": "low", d: curve(samples, lowest, low, range) }),
      plateau(m, samples, low, range),
    ),
    h("span.y.hi", textOf(high)),
    h("span.y.lo", textOf(low)),
    h("div.ends", h("span", "2 min ago"), h("span", "1 min"), h("span", "now")),
  );
}

/* ---------- Values decoded by the server ---------- */

/** A value in one piece, as text; undefined for an array, a record or a variant. */
function scalar(decoded) {
  const [kind, held] = Object.entries(decoded)[0] ?? [];
  switch (kind) {
    case "float":
      return held === null ? "not finite" : decimal(held);
    case "enumerator":
      return held.name || String(held.int32 ?? held.uint32 ?? held.int64 ?? held.uint64 ?? "");
    case "text":
      return `“${held}”`;
    case "array":
    case "record":
    case "variant":
      return undefined;
    default:
      return String(held);
  }
}

/** A decoded value, in full or, `compact`, on one line. */
function decoded(one, compact = false) {
  if (!one) return dash();
  const simple = scalar(one);
  if (simple !== undefined) {
    const octets = one.bytes !== undefined || one.handle !== undefined || one.raw !== undefined;
    return h(octets ? "span.mono" : "span", simple || "(empty)");
  }
  if (one.record) {
    const { fields } = one.record;
    if (compact)
      return h(
        "span",
        "(",
        fields.slice(0, 20).map((field, index) => [index ? ", " : "", decoded(field.value, true)]),
        fields.length > 20 ? ", …)" : ")",
      );
    return h(
      "dl",
      fields.slice(0, 100).map((field) => h("div", h("dt", field.name), h("dd", decoded(field.value)))),
      fields.length > 100 ? h("div", h("dt", `and ${fields.length - 100} more`)) : null,
    );
  }
  if (one.variant) {
    const { discriminant, alternative, value: held } = one.variant;
    return h(
      "span",
      discriminant ? [decoded(discriminant, true), " "] : null,
      alternative ? h("span.quiet", `${alternative} `) : null,
      held ? decoded(held, compact) : null,
    );
  }
  const items = one.array?.items ?? [];
  if (!items.length) return h("span.quiet", "empty");
  if (compact) return h("span", `[${count(items.length, "element")}]`);
  const few = items.slice(0, 20);
  const more = items.length > few.length ? h("p.quiet", `and ${items.length - few.length} more`) : null;
  if (few.every((item) => item.record)) {
    return h(
      "div.scroll",
      h(
        "table.sub",
        h(
          "thead",
          h(
            "tr",
            few[0].record.fields.slice(0, 20).map((field) => h("th", field.name)),
          ),
        ),
        h(
          "tbody",
          few.map((item) =>
            h(
              "tr",
              item.record.fields.slice(0, 20).map((field) => h("td", decoded(field.value, true))),
            ),
          ),
        ),
      ),
      more,
    );
  }
  return h(
    "div",
    few.map((item, index) => [index ? ", " : "", decoded(item, true)]),
    more,
  );
}

/** A Value of the API: decoded, or its octets. */
function shown(held, compact) {
  if (held.decoded) return decoded(held.decoded, compact);
  return h(
    "span",
    h("span.mono", held.raw || "(no octets)"),
    held.error ? h("span.tone-wait", ` not decoded: ${held.error}`) : null,
  );
}

const named = (values) =>
  h(
    "dl",
    Object.entries(values)
      .slice(0, 100)
      .map(([name, one]) => h("div", h("dt", name), h("dd", shown(one, true)))),
  );

/* ---------- Pieces of screens ---------- */

const header = (...kids) => h("header", kids);
const facts = (...pairs) =>
  h(
    "p.facts",
    pairs.filter(Boolean).map(([name, ...what]) => h("span", name, " ", h("b", what))),
  );
const tabs = (label, current, entries) =>
  h(
    "nav.tabs",
    { "aria-label": label },
    entries.map(([id, name, where]) =>
      h("a", { href: where, "aria-current": id === current ? "page" : null }, name),
    ),
  );
const definitions = (...pairs) =>
  pairs
    .filter((pair) => pair && pair[1] !== undefined && pair[1] !== null)
    .map(([name, ...what]) => [h("dt", name), h("dd", what)]);
const heads = (...names) =>
  h(
    "thead",
    h(
      "tr",
      names.map((name) => (name.startsWith("#") ? h("th.num", name.slice(1)) : h("th", name))),
    ),
  );
const option = (id, label, chosen) =>
  h("option", { value: id, selected: String(id) === String(chosen ?? "") }, label);

/** A choice kept in the address, so that it can be linked to and come back to. */
function chooser(name, label, chosen, options) {
  return h(
    "span.pair",
    h("label", { for: `by-${name}` }, label),
    h(
      "select",
      { id: `by-${name}`, "data-query": name },
      options.map(([id, words]) => option(id, words, chosen)),
      chosen && !options.some(([id]) => String(id) === chosen) ? option(chosen, chosen, chosen) : null,
    ),
  );
}

const field = (name, label, value, placeholder, list) =>
  h(
    "span.pair",
    h("label", { for: `by-${name}` }, label),
    h("input", {
      id: `by-${name}`,
      "data-query": name,
      value: value ?? "",
      placeholder,
      list,
      spellcheck: "false",
      autocomplete: "off",
    }),
  );

/** A button that acts on the RTI: anybody sees it, an administrator may press it. */
function deed(label, data) {
  const why = admin() ? null : "Only an administrator may do this";
  return h("button.deed", { type: "button", disabled: !admin(), title: why, ...data }, label);
}

const tools = (...buttons) =>
  h("p.tools", buttons, admin() || door.role === null ? null : h("span.quiet", "administrator only"));

/** What came of an action, where it was asked for. */
function note(place) {
  const { busy, said, error } = notes.get(place) ?? {};
  if (busy) return h("p.note", { role: "status" }, "…");
  if (error)
    return h(
      "p.note.tone-bad",
      { role: "alert" },
      icon("bad"),
      h("span", upper(error.message), error.hint ? [". ", quoted(error.hint)] : null),
    );
  return said ? h("p.note", { role: "status" }, icon("ok"), h("span", said)) : null;
}

/** The hints of the server may quote names between backquotes. */
const quoted = (words) => words.split("`").map((part, index) => (index % 2 ? h("code", part) : part));

/** In place of what is not read yet, or cannot be. */
function missing(id, args, query) {
  const error = problem(id, args, query);
  if (!error) return h("p.empty", "Reading…");
  return verdictBox({
    tone: "idle",
    title: error.status === 404 ? "Not there, or not any more" : "The server cannot tell",
    why: [upper(error.message), ". ", error.hint ? quoted(error.hint) : null],
  });
}

/** The title of the tab, which is also what a screen reader is told of. */
function title(words) {
  const shown = legible(words);
  if (document.title === shown) return;
  document.title = shown;
  document.getElementById("say").textContent = shown;
}

function contact(session) {
  if (!session?.state) return h("span.quiet", "unknown");
  if (session.state === "active") return h("span", ago(session.last_activity_at));
  return h(
    "span.tag.tone-wait",
    icon("wait", "warn"),
    `${session.state}, silent since ${clock(session.last_activity_at)}`,
  );
}

const TERMS = {
  regulating:
    "Time-regulating: it sends messages in timestamp order, so its time holds back the constrained federates.",
  constrained:
    "Time-constrained: it receives messages in timestamp order, so the time of the regulating federates holds it back.",
  GALT: "Greatest Available Logical Time: no message can come to the federate any more with an earlier timestamp. It is granted no time beyond.",
  LITS: "Least Incoming Timestamp: the earliest timestamp that a message may still come to the federate with.",
  Lookahead:
    "A time-regulating federate sends no message with a timestamp earlier than its logical time plus its lookahead.",
  TSO: "Timestamp order: messages delivered in the order of their timestamps.",
  RO: "Receive order: messages delivered as they come.",
};
const term = (name) => h("abbr", { title: TERMS[name] }, name);

/* ---------- Overview ---------- */

function home(query) {
  const seen = use("getOverview");
  const server = use("getServer", {}, {}, 5);
  if (!seen || !server) return [missing("getOverview")];
  const all = seen.federations
    .map(({ federation: one }) => ({ one, m: safely(() => model(one.name)) }))
    .map(({ one, m }) => ({ one, m, v: m ? safely(() => verdict(m)) : null }));
  const rank = { bad: 0, wait: 1, idle: 2, ok: 3 };
  const worst = all.filter(({ v }) => v && rank[v.tone] < 2).sort((a, b) => rank[a.v.tone] - rank[b.v.tone]);
  title(`${worst.length ? `▲ ${worst[0].one.name}: ${worst[0].v.brief}` : "Overview"} – ${server.name}`);
  return [
    verdictBox(
      all.length
        ? homeVerdict(seen, all, worst)
        : {
            tone: "idle",
            title: "No federation execution",
            why: "The server is ready. The first federate to call Create Federation Execution makes one.",
          },
      "h1",
    ),
    all.length
      ? h(
          "section",
          header(h("h2", "Federation executions")),
          h(
            "table.feds.stack",
            h(
              "thead",
              h(
                "tr",
                h("th.c-name", "Name"),
                h("th", "State"),
                h("th.c-plot", "Logical time"),
                h("th.num.c-n", "Federates"),
              ),
            ),
            h(
              "tbody",
              all.map(({ one, m, v }) =>
                h(
                  "tr",
                  { "data-key": one.name },
                  h("td", link(to("federations", one.name), h("span.name", one.name))),
                  h("td.wide", v ? stateOf(v) : null),
                  h("td.wide.c-plot", m ? safely(() => spark(m)) : null),
                  h("td.num", { "data-l": "Federates" }, one.federates),
                ),
              ),
            ),
          ),
        )
      : h(
          "section",
          header(h("h2", "Where federates connect")),
          h(
            "ul.listen",
            server.listeners
              .filter((one) => !one.transport.startsWith("admin"))
              .map((one) => h("li.mono", one.endpoint)),
          ),
        ),
    sessions(query, seen),
    h("p.more", link("#/diagnose", "A federate cannot join?")),
  ];
}

const stateOf = (v) =>
  v.tone === "ok" || v.tone === "idle"
    ? h("p", v.title)
    : h("p", h(`span.tag.tone-${v.tone}`, icon(v.tone), h("span", v.title)));

function homeVerdict(seen, all, worst) {
  const named = (one) => link(to("federations", one.name), one.name);
  // An element has one place: a verdict written twice is made twice.
  const inside = (m) => {
    const { title: words, proper } = verdict(m);
    const lower = (word, index) =>
      index === 0 && !proper && typeof word === "string" ? word[0].toLowerCase() + word.slice(1) : word;
    return [words].flat().map(lower);
  };
  if (!worst.length) {
    const { federates, sessions: open } = seen.counts ?? {};
    return {
      tone: "ok",
      title: `${count(all.length, "federation")} running, nothing is waiting`,
      why: seen.counts ? `${count(federates, "federate")} joined, ${count(open, "session")} open.` : null,
    };
  }
  if (worst.length > 1) {
    return {
      tone: worst[0].v.tone,
      title: `${worst.length} federations need attention`,
      also: worst.map(({ one, m, v }) => ({ tone: v.tone, what: [named(one), ": ", inside(m)] })),
    };
  }
  const [{ one, m }] = worst;
  const v = verdict(m);
  return { ...v, title: [named(one), ": ", inside(m)] };
}

function sessions(query, seen) {
  const filter = { host: query.get("host"), federation: query.get("of") };
  const found = pages("listSessions", {}, filter, 2);
  const weight = (one) => (one.state && one.state !== "active" ? 0 : one.federate ? 2 : 1);
  const order = (one) =>
    [weight(one), one.federate?.federation ?? "", String(one.federate?.handle ?? 0).padStart(10, "0")].join(
      "\n",
    );
  const rows = [...found.items].sort((a, b) => (order(a) < order(b) ? -1 : 1));
  const filtered = filter.host || filter.federation;
  return h(
    "section",
    header(h("h2", "Connected"), h("p", found.total === undefined ? "" : count(found.total, "session"))),
    found.total > 8 || filtered
      ? h(
          "div.filters",
          chooser("of", "Federation", filter.federation, [
            ["", "all"],
            ...seen.federations.map(({ federation: { name } }) => [name, name]),
          ]),
          field("host", "Address", filter.host, "any"),
        )
      : null,
    problem("listSessions", {}, found.first)
      ? missing("listSessions", {}, found.first)
      : rows.length
        ? h(
            "table.stack",
            heads("Federate", "Federation", "Address", "Transport", "Last message", "Session"),
            h(
              "tbody",
              rows.map((one) =>
                h(
                  "tr",
                  { "data-key": one.id },
                  h(
                    "td",
                    one.federate
                      ? federateLink(one.federate.federation, one.federate)
                      : h("span.quiet", one.connected ? "connected, not joined" : "not connected yet"),
                  ),
                  h(
                    "td",
                    { "data-l": "Federation" },
                    one.federate
                      ? link(to("federations", one.federate.federation), one.federate.federation)
                      : dash(),
                  ),
                  h("td", { "data-l": "Address" }, one.peer ?? dash()),
                  h("td.extra", { "data-l": "Transport" }, one.transport ?? dash()),
                  h("td.nowrap", { "data-l": "Last message" }, contact(one)),
                  h(
                    "td.extra",
                    { "data-l": "Session" },
                    link(to("sessions", one.id), h("span.mono", one.id)),
                  ),
                ),
              ),
            ),
          )
        : h("p.empty", filtered ? "No session matches." : "No federate is connected."),
    moreButton(found),
  );
}

/* ---------- Federation ---------- */

function federationHead(name, tab) {
  const info = use("getFederation", { federation: name }, {}, 2);
  return [
    h(
      "div.head",
      h("h1", name),
      info
        ? facts(
            ["time", info.time_representation],
            ["created", info.created_at ? clock(info.created_at) : "unknown"],
            ["modules", info.modules],
          )
        : null,
      tools(deed("Destroy…", { "data-ask": "destroy", "data-federation": name })),
    ),
    tabs("Federation", tab, [
      ["", "Now", to("federations", name)],
      ["objects", "Objects and values", to("federations", name, "objects")],
      ["traffic", "Traffic", to("federations", name, "traffic")],
      ["fom", "FOM", to("federations", name, "fom")],
    ]),
  ];
}

function absent(name) {
  use("getFederation", { federation: name }, {}, 5);
  title(`${name} is not there`);
  return [
    h("div.head", h("h1", name)),
    verdictBox({
      tone: "idle",
      title: "There is no such federation execution",
      why: "It was destroyed, or this is not its name.",
    }),
    h("p.more", link(toChosen("#/diagnose", { federation: name }), "A federate cannot join it?")),
  ];
}

/** A federation execution whose name no address can carry: the API gives no more than the overview. */
function unreachable(name) {
  const seen = use("getOverview", {}, {}, 2);
  if (!seen) return [missing("getOverview")];
  const m = model(name);
  title(`${name} cannot be opened`);
  return [
    h("div.head", h("h1", name)),
    verdictBox({
      tone: "idle",
      title: "This page cannot open a federation execution of this name",
      why: [
        "The API asks for a federation execution by its name, in an address, and no address can carry this one. ",
        m
          ? "Below is what the overview says of it. It can only be destroyed by a federate; its sessions can be ended here."
          : "Nor is there one of this name.",
      ],
    }),
    m?.timed.length ? h("section", header(h("h2", "Federates and logical time")), lanes(m)) : null,
    m && !m.timed.length ? h("section", header(h("h2", "Federates")), roster(m)) : null,
    m && name.length <= SHORT ? h("p.more", link(toChosen("#/", { of: name }), "Its sessions")) : null,
  ];
}

const within = (name, tab, body) => [federationHead(name, tab), body];

function federation(name) {
  const at = { federation: name };
  const m = model(name, true);
  if (!m) return within(name, "", missing("getTime", at, ALL));
  const v = verdict(m);
  const slow = m.rows.filter((row) => loadOf(m, row)?.status?.performance === "warn");
  for (const row of slow)
    v.also.push({
      tone: "wait",
      what: [federateLink(name, row), `: ${loadOf(m, row).status.reason ?? "its callbacks wait too long"}`],
    });
  title(`${v.tone === "ok" ? "" : "▲ "}${name}: ${v.brief}`);
  return within(name, "", [
    verdictBox(v),
    m.timed.length
      ? h("section", header(h("h2", "Federates and logical time")), lanes(m))
      : h("section", header(h("h2", "Federates")), roster(m)),
    m.points.length
      ? h(
          "section",
          header(h("h2", "Synchronization points")),
          h(
            "ul.points",
            m.points.map((point) => syncPoint(m, point)),
          ),
        )
      : null,
    h(
      "div.two",
      h(
        "div",
        m.timed.length
          ? h(
              "section",
              header(h("h2", "Progress"), h("p", "lowest logical time in blue, each federate in grey")),
              safely(
                () => progress(m),
                () => h("p.empty", "Not drawn."),
              ),
            )
          : null,
        loadGlance(m),
      ),
      trafficGlance(m),
    ),
    h("section", h("details", h("summary", "Details of the federation execution"), federationDetails(m))),
  ]);
}

function syncPoint(m, point) {
  const who = (handles) =>
    list(handles.map((handle) => federateLink(m.name, m.by.get(handle) ?? { handle })));
  const pip = (handle) =>
    point.unsuccessful.includes(handle) ? "i.fail" : point.achieved.includes(handle) ? "i.done" : "i";
  const open = point.state !== "synchronized";
  return h(
    "li",
    { "data-key": point.label },
    h(
      "div.row",
      h("b", point.label),
      h("span.quiet", open ? `${point.achieved.length} of ${point.members.length}` : point.state),
    ),
    h(
      "div.pips",
      { "aria-hidden": "true" },
      point.members.map((handle) => h(pip(handle))),
    ),
    point.pending.length ? h("p", "Waiting for ", who(point.pending), ".") : null,
    point.unsuccessful.length ? h("p.tone-bad", "Not successful for ", who(point.unsuccessful), ".") : null,
  );
}

/** A glance at the traffic: a sample at a time, so that a busy federation costs no more than a quiet one. */
function trafficGlance(m) {
  const sample = flow(
    "streamTraffic",
    { federation: m.name },
    { max_seconds: 10, max_records: 300, values: lacks.has("values") ? null : false },
    { most: 300 },
  );
  const rate = rates(sample, new Map(m.rows.map((row) => [row.handle, row.name])));
  return h(
    "section",
    header(
      h("h2", "Traffic"),
      h("p", rate.total, " messages per second, ", link(to("federations", m.name, "traffic"), "see them")),
    ),
    rate.ranked.length
      ? safely(() => ratesTable(rate, 5))
      : h("p.empty", "Nothing was sent in the last seconds."),
  );
}

/** What the server measures of a federate, as the overview gives it. */
const loadOf = (m, row) => loadsOf(m.name).get(row.handle);

function loadsOf(name) {
  const seen = overviewOf(name);
  return new Map((seen?.load ?? []).map((one) => [one.handle, one]));
}

function loadGlance(m) {
  const loads = m.rows.map((row) => ({ row, load: loadOf(m, row) })).filter(({ load }) => load);
  if (!loads.length) return null;
  const weight = ({ load }) =>
    (load.status?.performance === "warn" ? 1e9 : 0) + load.calls_per_second + load.callbacks_per_second;
  loads.sort((a, b) => weight(b) - weight(a) || a.row.handle - b.row.handle);
  return h(
    "section",
    header(h("h2", "Load"), h("p", "over ten seconds, the busiest first")),
    h(
      "table.load",
      heads("Federate", "#Calls/s", "#Callbacks/s", "#Waiting", "#Answer, ms"),
      h(
        "tbody",
        loads
          .slice(0, 12)
          .map(({ row, load }) =>
            h(
              "tr",
              { "data-key": row.handle },
              h(
                "td",
                h(
                  "span.tag",
                  load.status?.performance === "warn" ? icon("wait", "warn", load.status.reason) : null,
                  federateLink(m.name, row),
                ),
              ),
              h("td.num", load.calls_per_second.toFixed(1)),
              h("td.num", load.callbacks_per_second.toFixed(1)),
              h("td.num", load.callbacks_waiting === undefined ? dash() : plain(load.callbacks_waiting)),
              h("td.num", load.callback_response_ms_avg?.toFixed(1) ?? dash()),
            ),
          ),
      ),
    ),
    loads.length > 12 ? h("p.quiet", `and ${loads.length - 12} more`) : null,
  );
}

const onOff = (switches) =>
  Object.entries(switches ?? {}).map(([name, on]) => [
    upper(spaced(name)),
    typeof on === "boolean" ? (on ? h("b", "on") : h("span.quiet", "off")) : spaced(String(on)),
  ]);

function federationDetails(m) {
  const { info } = m;
  if (!info) return null;
  const lost = use("listLostFederates", { federation: m.name }, ALL, 5)?.items ?? [];
  return [
    h(
      "div.two",
      h(
        "dl.kv",
        definitions(
          ["HLA version", info.hla_version],
          [
            "Created",
            info.created_at ? clock(info.created_at) : "unknown",
            info.created_by?.host ? ` from ${info.created_by.host}` : "",
          ],
          ["MIM", info.mim],
          ["Object instances", plain(info.objects)],
          ["Regions", plain(info.regions)],
          ["Last save", info.save?.last?.label ?? "none"],
          [
            "Next save",
            info.save?.next
              ? [info.save.next.label, info.save.next.time ? ` at ${text(info.save.next.time)}` : ""]
              : null,
          ],
          ["Automatic resign directive", spaced(info.automatic_resign_action)],
        ),
      ),
      h("dl.kv", definitions(...onOff(info.switches))),
    ),
    lost.length
      ? h(
          "section",
          header(h("h3", `Lost federates, ${lost.length}`)),
          h(
            "table.stack",
            heads("Federate", "Type", "From", "Lost", "Why"),
            h(
              "tbody",
              lost.map((one, index) =>
                h(
                  "tr",
                  { "data-key": index },
                  h("td", one.handle === undefined ? one.name : federateLink(m.name, one)),
                  h("td", { "data-l": "Type" }, one.type),
                  h("td", { "data-l": "From" }, one.host ?? dash()),
                  h("td.nowrap", { "data-l": "Lost" }, clock(one.lost_at)),
                  h("td", { "data-l": "Why" }, one.cause ?? dash()),
                ),
              ),
            ),
          ),
        )
      : null,
    h(
      "p.more",
      link(toChosen("#/diagnose", { federation: m.name }), "A federate cannot join?"),
      " ",
      link(toChosen("#/trace-rules", { federation: m.name }), "Trace federates as they join"),
    ),
  ];
}

/* ---------- Objects ---------- */

/** Every class of a tree of the FOM, below its root. */
const classes = (root) => (root?.children ?? []).flatMap((node) => [node, ...classes(node)]);

function objects(name, handle, query) {
  const at = { federation: name };
  const by = query.get("registered_by");
  const filter = { class: query.get("class"), registered_by: by };
  const found = pages("listObjects", at, filter, 3, 200);
  if (found.loading && !found.items.length)
    return within(name, "objects", missing("listObjects", at, found.first));
  title(`Objects – ${name}`);
  const federates = use("listFederates", at, ALL, 5)?.items ?? [];
  const fom = use("getFom", at, {}, 60);
  const search = ui.search.trim().toLowerCase();
  const kept = found.items.filter(
    (one) =>
      (by || filter.class || !one.registered_by?.rti) &&
      (!search ||
        one.handle === search ||
        one.name.toLowerCase().includes(search) ||
        short(one.class.name).toLowerCase().includes(search)),
  );
  const groups = new Map();
  for (const one of kept) groups.set(one.class.name, [...(groups.get(one.class.name) ?? []), one]);
  const chosen = handle ?? kept[0]?.handle;
  return within(name, "objects", [
    h(
      "div.filters",
      h("input", {
        type: "search",
        id: "search",
        "aria-label": "Find an object instance by its name, its class or its handle",
        placeholder: "Name, class or handle",
        "data-ui": "search",
        value: ui.search,
      }),
      chooser("class", "Class", filter.class, [
        ["", "all"],
        ...classes(fom?.object_classes).map((node) => [node.qualified_name, short(node.qualified_name)]),
      ]),
      chooser("registered_by", "Registered by", by, [
        ["", "federates"],
        ...federates.map((one) => [one.handle, one.name]),
        ["rti", "the RTI (MOM)"],
      ]),
      h("span.quiet", objectCount(found, kept)),
    ),
    h(
      handle ? "div.split.one" : "div.split",
      h(
        "div.all",
        groups.size
          ? h(
              "table",
              h(
                "tbody",
                [...groups]
                  .sort(([a], [b]) => a.localeCompare(b))
                  .map(([one, members]) => [
                    h(
                      "tr.group",
                      { "data-key": `c${one}` },
                      h(
                        "th",
                        { colspan: 2, scope: "rowgroup" },
                        wrap(short(one)),
                        h("span.who", members.length),
                      ),
                    ),
                    members.map((object) =>
                      h(
                        "tr",
                        {
                          "data-key": `o${object.handle}`,
                          "aria-selected": object.handle === chosen ? "true" : null,
                        },
                        h(
                          "td",
                          link(
                            toChosen(to("federations", name, "objects", object.handle), query),
                            object.name,
                          ),
                        ),
                        h("td.quiet", registrant(object)),
                      ),
                    ),
                  ]),
              ),
            )
          : h("p.empty", "No object instance matches."),
        moreButton(found),
      ),
      chosen ? object(name, chosen) : null,
    ),
  ]);
}

function objectCount({ items, total, more }, kept) {
  if (more) return `${plain(total)} in all, the first ${plain(items.length)} read`;
  const hidden = items.length - kept.length;
  return `${plain(kept.length)} shown${hidden ? `, ${plain(hidden)} more with the RTI's own or out of the search` : ""}`;
}

function registrant({ registered_by: by }) {
  if (by?.rti) return "RTI";
  return by?.federate?.name ?? (by?.federate ? `federate ${by.federate.handle}, gone` : "");
}

function object(name, handle) {
  const at = { federation: name, object: handle };
  const one = use("getObject", at);
  if (!one) {
    const gone = problem("getObject", at)?.status === 404;
    return h("div.detail", gone ? h("h2", "This object instance was deleted") : missing("getObject", at));
  }
  const federates = new Map(
    (use("listFederates", { federation: name }, ALL, 5)?.items ?? []).map((row) => [row.handle, row]),
  );
  const who = (id) => federateLink(name, federates.get(id) ?? { handle: id });
  const owner = (attribute) => {
    const acquirers = attribute.acquirers.length
      ? h("small.tone-wait", "wanted by ", list(attribute.acquirers.map(who)))
      : null;
    if (attribute.owner !== undefined)
      return [
        who(attribute.owner),
        attribute.ownership === "owned" ? null : h("small.tone-wait", ` ${attribute.ownership}`),
        acquirers,
      ];
    return attribute.ownership === "owned_by_rti"
      ? "RTI"
      : [h("span.tone-wait", attribute.ownership), acquirers];
  };
  const last = (attribute) => attribute.name === "HLAprivilegeToDeleteObject";
  return h(
    "div.detail",
    { "data-key": `object${handle}` },
    h("p.back", link(to("federations", name, "objects"), "All object instances")),
    h(
      "header.head",
      h("h2", one.name),
      facts(["", short(one.class.name)], ["handle", one.handle], ["registered by", registrant(one)]),
    ),
    h(
      "table.stack.attributes",
      heads("Attribute", "Last value", "Updated", "#Timestamp", "Owner"),
      h(
        "tbody",
        [...one.attributes]
          .sort((a, b) => last(a) - last(b))
          .map((attribute) => {
            const held = attribute.last_value;
            const fresh = held && sinceThen(held.updated_at) < 1.5;
            return h(
              "tr",
              { "data-key": `a${attribute.handle}` },
              h(
                "td",
                { title: `handle ${attribute.handle}, ${attribute.order}, ${attribute.transportation}` },
                last(attribute) ? h("span.quiet", attribute.name) : attribute.name,
              ),
              h(
                "td.value.wide",
                held ? shown(held.value) : h("span.quiet", last(attribute) ? "–" : "no update yet"),
              ),
              h(
                fresh ? "td.nowrap.fresh" : "td.nowrap",
                { "data-l": "Updated" },
                held ? ago(held.updated_at) : "",
              ),
              h("td.num", { "data-l": "Timestamp" }, held?.timestamp ? text(held.timestamp) : ""),
              h("td", { "data-l": "Owner" }, owner(attribute)),
            );
          }),
      ),
    ),
    h(
      "section",
      header(
        h("h3", "Known by"),
        h(
          "p",
          one.known_by.length
            ? list(
                one.known_by.map((known) => [
                  who(known.federate),
                  known.known_class.name === one.class.name ? "" : ` as ${short(known.known_class.name)}`,
                ]),
              )
            : "no federate",
        ),
      ),
    ),
  );
}

/* ---------- Traffic ---------- */

const KINDS = {
  update: "Update",
  interaction: "Interaction",
  directed_interaction: "Directed interaction",
  register: "Register",
  delete: "Delete",
};

/** Messages per second, by class, over the last ten seconds or as long as the records go back. */
function rates({ records, opened, most, open }, called) {
  // A full list, or one that ended, goes from its oldest record to its newest; another, up to now.
  const whole = records.length === most || !open;
  const end = whole ? Date.parse(records[0]?.time ?? 0) : now;
  const kept = records.filter((record) => end - Date.parse(record.time) < 10000);
  const start = whole && kept.length ? Date.parse(kept.at(-1).time) : Math.max(opened, end - 10000);
  const seconds = Math.max(whole ? 0.05 : 0.5, Math.min(10, (end - start) / 1000));
  const tally = new Map();
  for (const record of kept) {
    if (!record.class) continue;
    const id = `${record.class} ${record.kind}`;
    const had = tally.get(id) ?? { class: record.class, kind: record.kind, n: 0, from: new Set() };
    had.n += 1;
    had.from.add(record.federate_name ?? called.get(record.federate) ?? `federate ${record.federate}`);
    tally.set(id, had);
  }
  const shownRate = (n) => (n / seconds >= 100 ? plain(Math.round(n / seconds)) : (n / seconds).toFixed(1));
  return {
    total: shownRate(kept.length),
    per: shownRate,
    ranked: [...tally.values()].sort((a, b) => b.n - a.n || (a.class < b.class ? -1 : 1)),
  };
}

function ratesTable(rate, rows) {
  const top = rate.ranked[0].n;
  return h(
    "table.bars",
    h(
      "tbody",
      rate.ranked
        .slice(0, rows)
        .map((one) =>
          h(
            "tr",
            { "data-key": one.class + one.kind },
            h(
              "td",
              wrap(short(one.class)),
              h(
                "small",
                `${KINDS[one.kind]?.toLowerCase() ?? one.kind} from ${[...one.from].slice(0, 4).join(", ")}`,
              ),
            ),
            h("td.num", rate.per(one.n)),
            h(
              "td.bar",
              g(
                "svg",
                { "aria-hidden": "true" },
                g("rect", { width: pct((one.n / top) * 100), height: 10, y: 2, rx: 2 }),
              ),
            ),
          ),
        ),
    ),
  );
}

/** The hour, minute, second and millisecond of a record. */
const instant = (iso) => `${clock(iso)}.${String(new Date(iso).getMilliseconds()).padStart(3, "0")}`;

function traffic(name, query) {
  const at = { federation: name };
  const filter = { kind: query.get("kind"), class: query.get("class") };
  const entry = flow("streamTraffic", at, filter, { most: 1000 });
  const federates = use("listFederates", at, ALL, 5)?.items ?? [];
  const called = new Map(federates.map((one) => [one.handle, one.name]));
  const fom = use("getFom", at, {}, 60);
  const names = new Map((use("listObjects", at, ALL, 10)?.items ?? []).map((one) => [one.handle, one.name]));
  title(`Traffic – ${name}`);
  const from = query.get("from");
  const kept = (ui.paused ?? entry.records).filter((record) => !from || String(record.federate) === from);
  const rate = rates(entry, called);
  const all = [...classes(fom?.object_classes), ...classes(fom?.interaction_classes)];
  return within(name, "traffic", [
    h(
      "section",
      header(
        h("h2", `${rate.total} messages per second`),
        h("p", "sent by the federates, over the last ten seconds"),
      ),
      rate.ranked.length
        ? h(
            "div.narrow",
            safely(() => ratesTable(rate, 8)),
          )
        : h("p.empty", "Nothing was sent."),
    ),
    h(
      "section",
      header(h("h2", "As it goes"), h("p", "newest first; what a federate sends, not what others receive")),
      h(
        "div.filters",
        chooser("kind", "Kind", filter.kind, [["", "all"], ...Object.entries(KINDS)]),
        chooser("class", "Class", filter.class, [
          ["", "all"],
          ...all.map((node) => [node.qualified_name, short(node.qualified_name)]),
        ]),
        chooser("from", "From", from, [
          ["", "all federates"],
          ...federates.map((one) => [one.handle, one.name]),
        ]),
        h("button", { type: "button", "data-do": "pause" }, ui.paused ? "Resume" : "Pause"),
        h("button", { type: "button", "data-do": "save", "data-what": "traffic" }, "Save"),
        entry.dropped
          ? h("span.tone-wait", `${entry.dropped} messages missed: this page reads too slowly`)
          : null,
      ),
      kept.length
        ? h(
            "table.stack",
            heads("Sent", "#Timestamp", "From", "Class", "Object", "Values"),
            h(
              "tbody",
              kept.slice(0, 80).map((record) =>
                h(
                  "tr",
                  { "data-key": `t${record.seq}` },
                  h("td.nowrap", instant(record.time)),
                  h("td.num", { "data-l": "Timestamp" }, record.timestamp ? text(record.timestamp) : dash()),
                  h(
                    "td",
                    { "data-l": "From" },
                    federateLink(name, {
                      handle: record.federate,
                      name: record.federate_name ?? called.get(record.federate),
                    }),
                  ),
                  h(
                    "td",
                    { "data-l": "Class" },
                    record.class ? h("span", wrap(short(record.class))) : "",
                    record.kind === "update"
                      ? null
                      : h("span.quiet", ` ${KINDS[record.kind]?.toLowerCase() ?? record.kind}`),
                  ),
                  h(
                    "td",
                    { "data-l": "Object" },
                    record.object
                      ? link(
                          to("federations", name, "objects", record.object),
                          record.object_name ?? names.get(record.object) ?? record.name ?? record.object,
                        )
                      : dash(),
                  ),
                  h("td.wide.value", named({ ...record.values, ...record.parameters })),
                ),
              ),
            ),
          )
        : h("p.empty", "Nothing matches yet."),
    ),
  ]);
}

/* ---------- FOM ---------- */

/** Who publishes and who subscribes to each class, put together from the declarations of the federates. */
function declared(name, federates) {
  const publish = new Map();
  const subscribe = new Map();
  const put = (map, id, who) => map.set(id, new Set([...(map.get(id) ?? []), who]));
  let complete = federates.length > 0;
  for (const one of federates) {
    const said = use(
      "getDeclarations",
      { federation: name, federate: one.handle },
      {},
      Math.max(10, federates.length),
    );
    if (!said) complete = false;
    for (const entry of [...(said?.object_classes ?? []), ...(said?.interaction_classes ?? [])]) {
      if (entry.published && entry.attribute?.name !== "HLAprivilegeToDeleteObject")
        put(publish, entry.class.name, one.name);
      if (entry.subscribed || entry.subscribed_with_regions) put(subscribe, entry.class.name, one.name);
    }
  }
  const above = (id) => id.split(".").map((_, index, all) => all.slice(0, index + 1).join("."));
  return {
    publish,
    subscribe,
    complete,
    // A federate that subscribes to a class receives its subclasses too.
    heard: (id) => above(id).some((one) => subscribe.has(one)),
    told: (id) => [...publish.keys()].some((one) => one === id || one.startsWith(`${id}.`)),
  };
}

function fom(name) {
  const at = { federation: name };
  const tree = use("getFom", at, {}, 60);
  if (!tree) return within(name, "fom", missing("getFom", at));
  const modules = use("listFomModules", at, ALL, 30)?.items ?? [];
  const federates = use("listFederates", at, ALL, 5)?.items ?? [];
  title(`FOM – ${name}`);
  const { publish, subscribe, complete, heard, told } = declared(name, federates);
  const search = ui.search.trim().toLowerCase();
  const number = /^\d+$/.test(search);
  const found = (one, id) => (number ? String(one.handle) === search : id.toLowerCase().includes(search));
  const matches = (node) =>
    !search ||
    found(node, short(node.qualified_name)) ||
    (node.attributes ?? node.parameters ?? []).some((one) => found(one, one.name)) ||
    node.children.some(matches);
  const who = ({ qualified_name: id }) => [
    publish.has(id) ? h("span.who", "published by ", [...publish.get(id)].join(", ")) : null,
    subscribe.has(id) ? h("span.who", "subscribed by ", [...subscribe.get(id)].join(", ")) : null,
    complete && publish.has(id) && !heard(id) ? h("span.who.tone-wait", "nobody subscribes") : null,
    complete && subscribe.has(id) && !told(id) ? h("span.who.tone-wait", "nobody publishes") : null,
  ];
  const own = (node) => {
    const rows = (node.attributes ?? node.parameters ?? []).filter(
      (one) => one.name !== "HLAprivilegeToDeleteObject",
    );
    if (!rows.length) return null;
    return h(
      "table",
      h(
        "tbody",
        rows.map((one) =>
          h(
            "tr",
            h("td", one.name),
            h("td.quiet", one.data_type ?? "–"),
            node.attributes
              ? [
                  h("td.quiet", one.order),
                  h("td.quiet", one.transportation),
                  h("td.quiet", one.update_type ?? "–"),
                ]
              : null,
            h("td.num.quiet", { title: "handle" }, one.handle),
          ),
        ),
      ),
    );
  };
  const branch = (node) => {
    if (!matches(node)) return null;
    const kids = node.children.map(branch).filter(Boolean);
    const table = own(node);
    const label = [
      h("span.cls", node.name),
      h("span.who", { title: "handle" }, node.handle),
      node.order ? h("span.who", `${node.order}, ${node.transportation}`) : null,
      who(node),
    ];
    if (!kids.length && !table) return h("li.leaf", { "data-key": node.qualified_name }, label);
    return h(
      "li",
      { "data-key": node.qualified_name },
      h(
        "details",
        { open: node.name !== "HLAmanager" },
        h("summary", label),
        table,
        kids.length ? h("ul", kids) : null,
      ),
    );
  };
  const roots = (node) => h("div.tree", h("ul", node.children.map(branch)));
  const types = tree.data_types.filter((one) => !one.name.startsWith("HLA"));
  const broughtBy = (one) => {
    const id = one.brought_by?.federate;
    return [
      id === undefined ? "–" : (federates.find((row) => row.handle === id)?.name ?? `federate ${id}`),
      h("span.quiet", one.brought_by?.service === "join" ? " on joining" : " on creation"),
    ];
  };
  return within(name, "fom", [
    h(
      "div.filters",
      h("input", {
        type: "search",
        id: "search",
        "aria-label": "Find a class, an attribute or a parameter by its name or its handle",
        placeholder: "Name or handle",
        "data-ui": "search",
        value: ui.search,
      }),
    ),
    h(
      "div.two",
      h("section", header(h("h2", "Object classes")), roots(tree.object_classes)),
      h("section", header(h("h2", "Interaction classes")), roots(tree.interaction_classes)),
    ),
    h(
      "section",
      header(
        h("h2", "FOM modules"),
        h("p", link(to("federations", name, "fom", "fdd"), "the merged FDD"), ", in XML"),
        h("button", { type: "button", "data-do": "save", "data-what": "modules" }, "Download them all"),
        note("modules"),
      ),
      h(
        "table.stack",
        heads("Designator", "Brought by", "#Octets"),
        h(
          "tbody",
          modules.map((one) =>
            h(
              "tr",
              { "data-key": one.index },
              h(
                "td",
                link(to("federations", name, "fom", "modules", one.index), one.designator),
                one.is_mim ? h("span.quiet", " (MIM)") : null,
                one.contributed ? null : h("span.quiet", " added nothing"),
              ),
              h("td", { "data-l": "Brought by" }, broughtBy(one)),
              h("td.num", { "data-l": "Octets" }, plain(one.bytes)),
            ),
          ),
        ),
      ),
    ),
    h(
      "div.two",
      h(
        "section",
        header(h("h2", "Data types of the modules")),
        types.length
          ? h(
              "table",
              h(
                "tbody",
                types.map((one) =>
                  h(
                    "tr",
                    h("td", one.name),
                    h("td.quiet", one.kind.replace(/([a-z])([A-Z])/g, "$1 $2").toLowerCase()),
                  ),
                ),
              ),
            )
          : h("p.empty", "None of their own."),
      ),
      h(
        "section",
        header(h("h2", "Dimensions")),
        h(
          "table",
          h(
            "tbody",
            tree.dimensions.map((one) =>
              h(
                "tr",
                h("td", one.name),
                h("td.num.quiet", { title: "handle" }, one.handle),
                h("td.num.quiet", one.upper_bound ? `0 to ${plain(one.upper_bound)}` : "–"),
              ),
            ),
          ),
        ),
      ),
      h("section", header(h("h2", "Switches of the FDD")), h("dl.kv", definitions(...onOff(tree.switches)))),
      h(
        "section",
        header(h("h2", "Transportation and update rates")),
        h(
          "table",
          h(
            "tbody",
            tree.transportation_types.map((one) =>
              h("tr", h("td", one.name), h("td.quiet", one.reliable ? "reliable" : "best effort")),
            ),
            tree.update_rates.map((one) =>
              h("tr", h("td", one.name), h("td.quiet", `${decimal(one.rate)} per second`)),
            ),
          ),
        ),
      ),
    ),
  ]);
}

/** An XML document of the API, to read and to keep. */
function xml(name, what, id, args, query) {
  const doc = use(id, args, query, Infinity);
  title(`${what} – ${name}`);
  return within(name, "fom", [
    h(
      "div.filters",
      h("p", link(to("federations", name, "fom"), "FOM")),
      h("h2", what),
      h(
        "button",
        { type: "button", "data-do": "save", "data-what": "xml", disabled: !doc, "data-name": what },
        "Download",
      ),
    ),
    doc
      ? h("pre.doc", { tabindex: 0 }, document.createTextNode(legibleLines(doc)))
      : missing(id, args, query),
  ]);
}

function fomDocument(name, kind, index) {
  if (kind === "fdd") return xml(name, "FDD", "getFom", { federation: name }, { format: "xml" });
  const module = use("listFomModules", { federation: name }, ALL, 30)?.items.find(
    (one) => String(one.index) === index,
  );
  return xml(name, module?.designator ?? `Module ${index}`, "getFomModule", { federation: name, index });
}

/* ---------- Federate ---------- */

/** The other federates of the federation execution, on the same tab: to compare them in one click. */
function peers(name, rows, handle, tab) {
  return h(
    "nav.peers",
    { "aria-label": `Federates of ${name}` },
    link(to("federations", name), name),
    h("span.quiet", "/"),
    rows.map((row) =>
      h(
        "a",
        {
          href: to("federations", name, "federates", row.handle, ...(tab ? [tab] : [])),
          "data-key": row.handle,
          "aria-current": row.handle === handle ? "page" : null,
        },
        row.name,
      ),
    ),
  );
}

function federate(name, handle, tab, query) {
  const who = { federation: name, federate: handle };
  const m = model(name, true);
  const row = m?.by.get(handle);
  if (m && !row) return departed(m, handle, tab);
  const detail = use("getFederate", who);
  const load = use("getPerformance", who);
  const raised = use("listExceptions", who, { limit: 100 }, 3)?.items ?? [];
  if (!row || !detail) return [missing("getTime", { federation: name }, ALL)];
  if (load) remember(name, handle, load);
  const v = federateVerdict(m, row, load, raised);
  title(`${v.tone === "ok" ? "" : "▲ "}${row.name} – ${name}`);
  const here = (...rest) => to("federations", name, "federates", handle, ...rest);
  const bodies = { declarations: federateDeclarations, objects: federateObjects, trace: federateTrace };
  return [
    h(
      "div.head",
      peers(name, m.rows, handle, tab),
      h("h1", row.name),
      facts(
        ["type", detail.type],
        ["handle", handle],
        ["from", detail.peer ?? detail.host ?? "unknown", detail.transport ? ` (${detail.transport})` : ""],
        ["joined", detail.joined_at ? clock(detail.joined_at) : "unknown"],
        detail.session
          ? ["session", link(to("sessions", detail.session), h("span.mono", detail.session))]
          : null,
      ),
      tools(
        deed("Resign…", {
          "data-ask": "resign",
          "data-federation": name,
          "data-federate": handle,
          "data-name": row.name,
        }),
      ),
    ),
    tabs("Federate", tab, [
      ["", "Now", here()],
      ["declarations", "Declarations", here("declarations")],
      ["objects", "Objects it knows", here("objects")],
      ["trace", "Trace", here("trace")],
    ]),
    verdictBox(v),
    (bodies[tab] ?? federateNow)({ name, handle, who, m, detail, load, raised, row, query }),
  ];
}

function departed(m, handle, tab) {
  const gone = use("listLostFederates", { federation: m.name }, ALL, 5)?.items.find(
    (one) => one.handle === handle,
  );
  const [told] = events(
    { federation: m.name, federate: handle, limit: 80 },
    (event) => about(event.federation, m.name) && event.federate?.handle === handle,
  );
  const name = gone?.name ?? told?.federate.name;
  const back = m.rows.find((row) => row.name === name);
  title(`▲ ${name ?? `Federate ${handle}`}: ${gone ? "lost" : "not joined"}`);
  return [
    h(
      "div.head",
      peers(m.name, m.rows, handle, tab),
      h("h1", name ?? `Federate ${handle}`),
      gone
        ? facts(["type", gone.type ?? "unknown"], ["handle", handle], ["from", gone.host ?? "unknown"])
        : facts(["handle", handle]),
    ),
    verdictBox(
      gone
        ? {
            tone: "bad",
            title: `Lost at ${clock(gone.lost_at)}`,
            why: [lostWords(gone), " The RTI resigned it. The events tell what came before."],
          }
        : { tone: "idle", title: "Not joined", why: "It resigned, or no federate has this handle." },
    ),
    back
      ? h(
          "p.more",
          `A federate of the same name joined again, with the handle ${back.handle}: `,
          link(
            to("federations", m.name, "federates", back.handle, ...(tab ? [tab] : [])),
            `go to ${back.name}`,
          ),
        )
      : null,
  ];
}

function federateVerdict(m, row, load, raised) {
  const also = [];
  const name = (one) => federateLink(m.name, one);
  const lately = raised.filter((one) => sinceThen(one.time) < 60);
  if (lately.length)
    also.push({
      tone: "wait",
      what: `${count(lately.length, "exception")} in the last minute, the last one ${lately[0].exception} from ${lately[0].service}`,
    });
  if (load?.status?.performance === "warn")
    also.push({ tone: "wait", what: load.status.reason ?? "Its callbacks wait too long" });
  const session = m.session.get(row.handle);
  if (session?.state && session.state !== "active") {
    return {
      tone: "wait",
      title: `No contact since ${clock(session.last_activity_at)}`,
      also,
      why: `Its session is ${session.state}. The RTI keeps it for a while so that the federate may resume it, then the federate is lost.`,
    };
  }
  const point = m.points.find((one) => one.pending.includes(row.handle));
  if (point && !m.timed.length) {
    return {
      tone: "wait",
      title: ["Has not achieved synchronization point ", point.label],
      also,
      why:
        point.pending.length === 1
          ? "It is the last one."
          : `${count(point.pending.length - 1, "other")} ${point.pending.length === 2 ? "has" : "have"} not either.`,
    };
  }
  if (point) also.push({ tone: "wait", what: ["Has not achieved synchronization point ", point.label] });
  if (m.held && m.holders.includes(row)) {
    const behind = m.waiting.filter((one) => one !== row);
    return {
      tone: "wait",
      title: `Holds the federation back, for ${round(m.still)}`,
      also,
      why: [
        `It was granted ${text(row.logical_time)} and has not asked to advance since. `,
        list(behind.map(name)),
        behind.length > 1 ? " wait for it." : " waits for it.",
      ],
    };
  }
  if (m.held && row.state === "advancing") {
    return {
      tone: "wait",
      title: m.holders.length
        ? ["Waits for ", list(m.holders.map(name)), `, for ${round(m.still)}`]
        : `Waits for ${round(m.still)}`,
      also,
      why: [
        `It asked for ${text(row.request?.time)} (${REQUESTS[row.request?.kind] ?? "unknown"}) and gets nothing beyond `,
        row.galt ? `${text(row.galt)}, its GALT.` : "its logical time. ",
        row.galt || m.holders.length ? null : UNREGULATED,
      ],
    };
  }
  const ten = load?.windows.find((one) => one.seconds === 10);
  const waiting = load?.queue.callbacks_waiting;
  const why = !ten
    ? null
    : ten.callback_response_ms_avg === undefined
      ? "It received no callback in the last ten seconds."
      : `It answers a callback in ${ten.callback_response_ms_avg.toFixed(1)} ms on average, and ${waiting === "0" ? "none waits" : `${plain(waiting)} wait`} to be sent to it.`;
  const said =
    row.state === "advancing"
      ? `Advancing to ${text(row.request?.time)}`
      : row.regulating || row.constrained
        ? `Granted ${text(row.logical_time)}`
        : "Joined, without time management";
  return { tone: "ok", title: said, why, also };
}

/** Where the cause of an exception shows. */
function explained(name, handle, { exception, message }) {
  const here = (...rest) => to("federations", name, "federates", handle, ...rest);
  const instance = /object instance (\d+)/.exec(message)?.[1];
  if (instance && /^Attribute|ObjectInstance|Ownership|Delete/.test(exception))
    return link(to("federations", name, "objects", instance), "see the object");
  if (/NotPublished$/.test(exception)) return link(here("declarations"), "see its declarations");
  if (/LogicalTime|Lookahead|TimeAdvancing/.test(exception)) return link(here(), "see its time");
  if (/NotDefined$|^Invalid\w+Handle$|^NameNotFound$/.test(exception))
    return link(to("federations", name, "fom"), "see the FOM");
  if (/^SynchronizationPoint/.test(exception))
    return link(to("federations", name), "see the synchronization points");
  return null;
}

const loads = new Map(); // federation and handle → the load of a federate, while the page was open

function remember(name, handle, load) {
  const place = `${name}\n${handle}`;
  const samples = loads.get(place) ?? [];
  const ten = load.windows.find((one) => one.seconds === 10);
  if (!ten || samples.at(-1)?.at === now) return;
  samples.push({
    at: now,
    calls: ten.calls_per_second,
    callbacks: ten.callbacks_per_second,
    waiting: Number(load.queue.callbacks_waiting),
  });
  loads.set(
    place,
    samples.filter((sample) => sample.at >= now - SPAN * 1000),
  );
}

/** A curve of the last two minutes, from zero. */
function trend(label, samples, pick) {
  const top = samples.reduce((most, one) => Math.max(most, pick(one)), 1);
  const last = samples.at(-1);
  const x = (at) => (((at - (now - SPAN * 1000)) / (SPAN * 1000)) * 1000).toFixed(1);
  const d = samples
    .map((one, index) => `${index ? "L" : "M"}${x(one.at)} ${(97 - (pick(one) / top) * 92).toFixed(1)}`)
    .join("");
  return h(
    "div.trend",
    h("span.quiet", label),
    h("b", last ? decimal(Number(pick(last).toFixed(1))) : "–"),
    plot(
      `${label} over the last two minutes, ${decimal(Number(top.toFixed(1)))} at most`,
      g("path.main", { d }),
    ),
  );
}

function federateNow({ name, handle, m, detail, load, raised, row }) {
  const company = m.held ? m.holders.filter((one) => one !== row) : [];
  const rate = (field, digits) =>
    (load?.windows ?? []).map((one) =>
      h("td.num", one[field] === undefined ? dash() : one[field].toFixed(digits)),
    );
  const { counters, sync_points: points } = detail;
  const pair = (label, out, back) =>
    h(
      "tr",
      h("td", label),
      h("td.num", plain(counters[out] ?? "–")),
      h("td.num", plain(counters[back] ?? "–")),
    );
  const samples = loads.get(`${name}\n${handle}`) ?? [];
  return [
    row.regulating || row.constrained
      ? h(
          "section",
          header(
            h("h2", "Logical time"),
            h(
              "p",
              row.grants === undefined ? "" : `${count(plain(row.grants), "grant")}, `,
              plain(row.queues.timestamp_order),
              " ",
              term("TSO"),
              " and ",
              plain(row.queues.receive_order),
              " ",
              term("RO"),
              " messages queued",
            ),
          ),
          lanes(m, [row, ...company], []),
        )
      : null,
    h(
      "div.two",
      h(
        "section",
        header(h("h2", "Exceptions"), h("p", "raised by its calls, newest first")),
        raised.length
          ? h(
              "ul.events",
              raised
                .slice(0, 12)
                .map((one) =>
                  h(
                    "li",
                    { "data-key": one.time + one.exception },
                    h("time", { datetime: one.time }, clock(one.time)),
                    icon("wait", "warn"),
                    h("span", h("b", one.exception), ` from ${one.service}: ${one.message}`),
                    h(
                      "span.hint",
                      one.hint ? [quoted(upper(one.hint)), ". "] : null,
                      explained(name, handle, one),
                    ),
                  ),
                ),
            )
          : h("p.empty", "None since it joined."),
        raised.length > 12 ? h("p.quiet", `and ${raised.length - 12} more`) : null,
      ),
      h(
        "section",
        header(h("h2", "Load")),
        h(
          "div.trends",
          safely(() => trend("Calls per second", samples, (one) => one.calls)),
          safely(() => trend("Callbacks per second", samples, (one) => one.callbacks)),
          safely(() => trend("Callbacks waiting", samples, (one) => one.waiting)),
        ),
        h(
          "table",
          heads("Average over the last", "#1 s", "#10 s", "#60 s"),
          h(
            "tbody",
            h("tr", h("td", "Calls per second"), rate("calls_per_second", 1)),
            h("tr", h("td", "Callbacks per second"), rate("callbacks_per_second", 1)),
            h("tr", h("td", "Answer to a callback, ms"), rate("callback_response_ms_avg", 2)),
            h("tr", h("td", "Longest answer, ms"), rate("callback_response_ms_max", 2)),
            h("tr", h("td", "Callback waits in the RTI, ms"), rate("queue_ms_avg", 2)),
            h("tr", h("td", "Longest wait, ms"), rate("queue_ms_max", 2)),
          ),
        ),
        load
          ? h(
              "p.quiet",
              `${plain(load.queue.callbacks_waiting)} callbacks wait, ${plain(load.queue.callbacks_awaiting_response)} sent and not answered. In all ${plain(load.totals.calls)} calls, ${plain(load.totals.callbacks)} callbacks, ${plain(load.totals.exceptions)} exceptions.`,
            )
          : null,
      ),
    ),
    h(
      "div.two",
      h(
        "section",
        header(h("h2", "Since it joined")),
        h(
          "table",
          heads("", "#Sent", "#Received"),
          h(
            "tbody",
            pair("Attribute updates", "updates_sent", "reflections_received"),
            pair("Interactions", "interactions_sent", "interactions_received"),
            pair("Directed interactions", "directed_interactions_sent", "directed_interactions_received"),
            h("tr", h("th", ""), h("th.num", "Registered"), h("th.num", "Discovered")),
            pair("Object instances", "objects_registered", "objects_discovered"),
            h("tr", h("th", ""), h("th.num", "By it"), h("th.num", "For it")),
            pair("Updated, reflected", "objects_updated", "objects_reflected"),
            pair("Deleted, removed", "objects_deleted", "objects_removed"),
          ),
        ),
      ),
      h(
        "section",
        header(h("h2", "State")),
        h(
          "dl.kv",
          definitions(
            ["Federate", spaced(detail.federate_state)],
            ["Save", spaced(detail.save_state)],
            ["Restore", spaced(detail.restore_state)],
            [
              "Synchronization points",
              points.length ? points.map((one) => `${one.label}: ${spaced(one.status)}`).join(", ") : "none",
            ],
            ["FOM modules it gave", detail.modules.join(", ") || "none"],
            ["Objects it may delete", plain(counters.objects_deletable ?? "–")],
            ["Service report file", detail.service_report_file],
          ),
        ),
        h("details", h("summary", "Switches"), h("dl.kv", definitions(...onOff(detail.switches)))),
      ),
    ),
  ];
}

/* Declarations */

function federateDeclarations({ name, handle, who, query }) {
  const scope = query.get("scope") ?? "user";
  const said = use("getDeclarations", who, { scope }, 5);
  const ddm = use("getDdm", who, {}, 5);
  if (!said) return missing("getDeclarations", who, { scope });
  const groups = new Map();
  for (const entry of said.object_classes)
    groups.set(entry.class.name, [...(groups.get(entry.class.name) ?? []), entry]);
  const reads = (entry) => {
    const ways = [
      entry.subscribed === "passive" ? "passively" : entry.subscribed ? "yes" : "",
      entry.subscribed_with_regions ? "by region" : "",
    ].filter(Boolean);
    return ways.length
      ? [ways.join(", "), entry.update_rate ? h("span.quiet", ` at ${entry.update_rate}`) : null]
      : dash();
  };
  const row = (label, entry, id) =>
    h(
      "tr",
      { "data-key": id },
      h("td", label),
      h("td", { "data-l": "Publishes" }, entry.published ? "yes" : dash()),
      h("td", { "data-l": "Subscribes" }, reads(entry)),
      h("td.quiet", { "data-l": "Order" }, entry.order),
      h("td.quiet", { "data-l": "Transportation" }, entry.transportation),
    );
  return [
    h(
      "section",
      header(
        h("h2", "Object classes"),
        chooser("scope", "Of", scope, [
          ["user", "its own FOM"],
          ["mom", "the MOM"],
          ["all", "both"],
        ]),
      ),
      groups.size
        ? h(
            "table.stack.declared",
            heads("Attribute", "Publishes", "Subscribes", "Order", "Transportation"),
            h(
              "tbody",
              [...groups].map(([id, entries]) => [
                h(
                  "tr.group",
                  { "data-key": id },
                  h(
                    "th",
                    { colspan: 5, scope: "rowgroup" },
                    wrap(short(id)),
                    h("span.who", { title: "handle" }, entries[0].class.handle),
                  ),
                ),
                entries.map((entry) => row(entry.attribute.name, entry, `${id}/${entry.attribute.handle}`)),
              ]),
            ),
          )
        : h("p.empty", "It neither publishes nor subscribes to an object class."),
    ),
    h(
      "section",
      header(h("h2", "Interaction classes")),
      said.interaction_classes.length
        ? h(
            "table.stack.declared",
            heads("Class", "Publishes", "Subscribes", "Order", "Transportation"),
            h(
              "tbody",
              said.interaction_classes.map((entry) =>
                row(
                  h("span", { title: `handle ${entry.class.handle}` }, wrap(short(entry.class.name))),
                  entry,
                  `i${entry.class.handle}`,
                ),
              ),
            ),
          )
        : h("p.empty", "It neither publishes nor subscribes to an interaction class."),
    ),
    said.directed_interactions.length
      ? h(
          "section",
          header(h("h2", "Directed interactions")),
          h(
            "table.stack",
            heads("Object class", "Interaction class", "Publishes", "Subscribes"),
            h(
              "tbody",
              said.directed_interactions.map((entry) =>
                h(
                  "tr",
                  h("td", wrap(short(entry.object_class.name))),
                  h("td.wide", wrap(short(entry.interaction_class.name))),
                  h("td", { "data-l": "Publishes" }, entry.published ? "yes" : dash()),
                  h("td", { "data-l": "Subscribes" }, entry.subscribed ? spaced(entry.subscribed) : dash()),
                ),
              ),
            ),
          ),
        )
      : null,
    regions(name, ddm),
    h("p.more", link(to("federations", name, "fom"), "Who publishes and subscribes to each class")),
  ];
}

function regions(name, ddm) {
  if (!ddm?.regions.length && !ddm?.update_associations.length) return null;
  const bounds = ({ lower, upper }) => (lower === undefined ? "–" : `${lower} to ${upper}`);
  const subscriptions = [
    ...ddm.object_subscriptions
      .filter((one) => one.region)
      .map((one) => ({ ...one, what: `${short(one.class.name)}.${one.attribute.name}` })),
    ...ddm.interaction_subscriptions
      .filter((one) => one.region)
      .map((one) => ({ ...one, what: short(one.class.name) })),
  ];
  return [
    h(
      "section",
      header(h("h2", "Regions")),
      h(
        "table.stack",
        heads("Region", "Extents", "Waiting for Commit Region Modifications"),
        h(
          "tbody",
          ddm.regions.map((region) => {
            const pending = region.extents.filter((one) => one.pending);
            return h(
              "tr",
              h("td", region.handle, region.specification ? null : h("span.quiet", " template")),
              h(
                "td",
                { "data-l": "Extents" },
                region.extents.map((one) => `${one.dimension.name} ${bounds(one)}`).join(", ") || dash(),
              ),
              h(
                "td",
                { "data-l": "Waiting" },
                pending.length
                  ? h(
                      "span.tone-wait",
                      pending.map((one) => `${one.dimension.name} ${bounds(one.pending)}`).join(", "),
                    )
                  : dash(),
              ),
            );
          }),
        ),
      ),
    ),
    subscriptions.length
      ? h(
          "section",
          header(h("h3", "Subscriptions by region")),
          h(
            "table.stack",
            heads("To", "Region", "How", "Update rate"),
            h(
              "tbody",
              subscriptions.map((one) =>
                h(
                  "tr",
                  h("td", wrap(one.what)),
                  h("td", { "data-l": "Region" }, one.region),
                  h("td", { "data-l": "How" }, one.mode === "passive" ? "passively" : "actively"),
                  h("td", { "data-l": "Update rate" }, one.update_rate ?? dash()),
                ),
              ),
            ),
          ),
        )
      : null,
    ddm.update_associations.length
      ? h(
          "section",
          header(h("h3", "Regions of its updates")),
          h(
            "table.stack",
            heads("Object", "Attribute", "Region", "In effect"),
            h(
              "tbody",
              ddm.update_associations.map((one) =>
                h(
                  "tr",
                  h("td", link(to("federations", name, "objects", one.object), one.object)),
                  h("td", { "data-l": "Attribute" }, one.attribute.name),
                  h("td", { "data-l": "Region" }, one.region),
                  h("td", { "data-l": "In effect" }, one.in_effect ? "yes" : h("span.tone-wait", "not yet")),
                ),
              ),
            ),
          ),
        )
      : null,
  ];
}

function federateObjects({ name, who }) {
  const known = pages("listKnownObjects", who, {}, 5);
  if (!known.items.length && known.loading) return missing("listKnownObjects", who, known.first);
  return h(
    "section",
    header(h("h2", count(plain(known.total ?? known.items.length), "object instance"))),
    known.items.length
      ? h(
          "table.stack",
          heads("Object", "Handle", "Known as", "Attributes it owns"),
          h(
            "tbody",
            known.items.map((one) => {
              const owned = one.owned_attributes
                .filter((attribute) => attribute.name !== "HLAprivilegeToDeleteObject")
                .map((attribute) => attribute.name);
              const other = one.registered_class.name !== one.known_class.name;
              return h(
                "tr",
                { "data-key": one.handle },
                h("td", link(to("federations", name, "objects", one.handle), one.name)),
                h("td.quiet", { "data-l": "Handle" }, one.handle),
                h(
                  "td",
                  { "data-l": "Known as" },
                  h(
                    "span",
                    wrap(short(one.known_class.name)),
                    other ? h("span.quiet", ` (registered as ${short(one.registered_class.name)})`) : null,
                  ),
                ),
                h("td", { "data-l": "Owns" }, owned.length ? owned.join(", ") : dash()),
              );
            }),
          ),
        )
      : h("p.empty", "It neither registered nor discovered an object instance."),
    moreButton(known),
  );
}

/* ---------- Trace ---------- */

const GROUPS = {
  federation_management: "Federation management",
  declaration_management: "Declaration management",
  object_management: "Object management",
  ownership_management: "Ownership management",
  time_management: "Time management",
  ddm: "Data distribution management",
  support_services: "Support services",
};

/** The group of a service or a callback, by its name. */
function group(service) {
  if (/Region/.test(service)) return "ddm";
  if (/Ownership|Divest/.test(service)) return "ownership_management";
  if (/^(Get|Set|Normalize)|Callback|Switch$/.test(service)) return "support_services";
  if (
    /^(Time|NextMessage|FlushQueue|Enable|Disable|Query(GALT|LITS|Logical|Lookahead)|ModifyLookahead|Retract|RequestRetraction)|OrderType/.test(
      service,
    )
  )
    return "time_management";
  if (/^(Un)?([Pp]ublish|[Ss]ubscribe)|RegistrationForObjectClass|^TurnInteractions/.test(service))
    return "declaration_management";
  if (/Federat(e|ion)|Synchroniz|Connect|Save|Restore/.test(service)) return "federation_management";
  return "object_management";
}

/** The octets of a byte string as Rust writes it. */
function octets(literal) {
  const plainMarks = { 0: 0, n: 10, r: 13, t: 9, "\\": 92, '"': 34, "'": 39 };
  return [...literal.matchAll(/\\x([0-9a-f]{2})|\\([0nrt\\"'])|([\s\S])/g)].map(([, hex, mark, char]) =>
    hex ? parseInt(hex, 16) : mark ? plainMarks[mark] : char.charCodeAt(0),
  );
}

const gists = new WeakMap(); // the arguments of a call → what is shown of them

/** The protobuf message of a call, as the server writes it for diagnosis, made shorter: a hint, not a format. */
function gist(said, representation) {
  if (!gists.has(said)) gists.set(said, gistOf(said.debug.slice(0, 5000), representation));
  return gists.get(said);
}

// The text comes from a federate: every repetition below has an end, so that none is tried over and over.
function gistOf(debug, representation) {
  const [opening] = /^\w{1,80}\(\w{1,80}(?: \{ )?/.exec(debug) ?? [];
  if (!opening) return debug;
  const read = (kind, literal) => {
    const bytes = octets(literal);
    const view = new DataView(Uint8Array.from(bytes).buffer);
    if (kind.startsWith("LogicalTime") && bytes.length === 8) {
      return representation === "HLAinteger64Time"
        ? text({ integer: String(view.getBigInt64(0)) })
        : text({ float: view.getFloat64(0) });
    }
    if (kind.endsWith("Handle") && bytes.length === 8) return String(view.getBigUint64(0));
    if (kind.endsWith("Handle") && bytes.length === 4) return String(view.getUint32(0));
    return bytes.map((byte) => byte.toString(16).padStart(2, "0")).join("");
  };
  return debug
    .slice(opening.length)
    .replace(/ \}\)$|\)$/, "")
    .replace(/\b(\w{1,60}) \{ data: b"((?:[^"\\]|\\.){0,300})" \}/g, (_, kind, literal) =>
      read(kind, literal),
    )
    .replace(/\bSome\(([^()]{0,500})\)/g, "$1")
    .replace(/\b\w{1,60}Set \{ \w{1,60}: (\[[^\]]{0,500}\]) \}/g, "$1");
}

/** What to trace, and where it goes; the same for one federate and for a rule. */
function traceFields(config = {}) {
  const groups = (config.services ?? []).filter((one) => one.startsWith("group:")).map((one) => one.slice(6));
  const names = (config.services ?? []).filter((one) => !one.startsWith("group:")).join(" ");
  const off = !admin();
  const radio = (id, label) =>
    h(
      "label.check",
      h("input", {
        type: "radio",
        name: "destination",
        value: id,
        checked: (config.destination ?? "stream") === id,
        disabled: off,
      }),
      label,
    );
  return [
    h(
      "fieldset",
      h("legend", "Services ", h("span.quiet", "(none: every one, and every callback)")),
      h(
        "div.checks",
        Object.entries(GROUPS).map(([id, label]) =>
          h(
            "label.check",
            h("input", {
              type: "checkbox",
              name: "group",
              value: id,
              checked: groups.includes(id),
              disabled: off,
            }),
            label,
          ),
        ),
      ),
      h(
        "label",
        "And these services and callbacks ",
        h("input", {
          name: "names",
          value: names,
          placeholder: "UpdateAttributeValues ReflectAttributeValues",
          spellcheck: "false",
          disabled: off,
        }),
      ),
    ),
    h(
      "fieldset",
      h("legend", "Where it goes"),
      h(
        "div.checks",
        h(
          "label.check",
          h("input", {
            type: "checkbox",
            name: "callbacks",
            checked: config.callbacks ?? true,
            disabled: off,
          }),
          "With the callbacks",
        ),
        radio("stream", "To this page"),
        radio("file", "To files on the server"),
        radio("both", "To both"),
      ),
      h(
        "div.files",
        h(
          "label",
          "Directory ",
          h("input", {
            name: "directory",
            value: config.file?.directory ?? "",
            spellcheck: "false",
            disabled: off,
          }),
        ),
        h(
          "label",
          "Files kept ",
          h("input", {
            name: "files_to_keep",
            type: "number",
            min: 1,
            value: config.file?.files_to_keep ?? 10,
            disabled: off,
          }),
        ),
        h(
          "label",
          "Size of one, MB ",
          h("input", {
            name: "max_file_size_mb",
            type: "number",
            min: 1,
            value: config.file?.max_file_size_mb ?? 100,
            disabled: off,
          }),
        ),
      ),
    ),
  ];
}

function traceConfig(form) {
  const data = new FormData(form);
  const names = String(data.get("names") ?? "")
    .split(/[\s,]+/)
    .filter(Boolean);
  const destination = data.get("destination") ?? "stream";
  const file = {
    directory: data.get("directory") || undefined,
    files_to_keep: Number(data.get("files_to_keep")) || undefined,
    max_file_size_mb: data.get("max_file_size_mb") || undefined,
  };
  return {
    enabled: true,
    services: [...data.getAll("group").map((id) => `group:${id}`), ...names],
    callbacks: data.has("callbacks"),
    destination,
    ...(destination === "stream" ? {} : { file }),
  };
}

function federateTrace({ name, handle, who, m, detail, row, query }) {
  const config = use("getTrace", who, {}, 3);
  if (!config) return missing("getTrace", who);
  const place = `trace ${name} ${handle}`;
  const rules = (use("listTraceRules", {}, ALL, 10)?.items ?? []).filter((rule) =>
    matchesRule(rule, name, row.name, detail.type),
  );
  const form = h(
    "form.trace",
    {
      "data-key": place,
      "data-do": "trace",
      "data-place": place,
      "data-federation": name,
      "data-federate": handle,
      "data-name": row.name,
      autocomplete: "off",
    },
    traceFields(config),
    h(
      "p.buttons",
      h(
        "button",
        { name: "what", value: "start", disabled: !admin() },
        config.enabled ? "Change the trace" : "Start the trace",
      ),
      h(
        "button",
        {
          name: "what",
          value: "rule",
          disabled: !admin(),
          title: "From Join Federation Execution on, as long as the server runs",
        },
        `Trace ${row.name} each time it joins`,
      ),
      admin() ? null : h("span.quiet", "administrator only"),
    ),
  );
  const armed = rules.length
    ? h(
        "p.quiet",
        `${count(rules.length, "rule")} trace${rules.length === 1 ? "s" : ""} it as it joins: `,
        link(toChosen("#/trace-rules", { federation: name }), "see"),
      )
    : null;
  if (!config.enabled) {
    return h(
      "section",
      header(
        h("h2", "Trace is off"),
        h("p", "a trace lists every call the federate makes and every callback it receives"),
      ),
      form,
      note(place),
      armed,
    );
  }
  const goes =
    config.destination === "stream"
      ? null
      : h(
          "p.quiet",
          "It goes to files in ",
          h("span.mono", config.file.directory),
          ", on the machine of the server.",
        );
  return h(
    "section",
    header(h("h2", "Calls and callbacks"), h("p", "newest first")),
    h(
      "div.filters",
      h(
        "button",
        {
          type: "button",
          "data-do": "trace-off",
          "data-federation": name,
          "data-federate": handle,
          "data-name": row.name,
          "data-place": place,
          disabled: !admin(),
        },
        "Stop the trace",
      ),
      h("details.more-of", h("summary", "Change what is traced"), form),
    ),
    note(place),
    armed,
    goes,
    config.destination === "file" ? null : traceList(who, m, query),
  );
}

function traceList(who, m, query) {
  const entry = flow("streamTrace", who, {}, { most: 2000, resume: true });
  const names = new Map(
    (use("listObjects", { federation: who.federation }, ALL, 10)?.items ?? []).map((one) => [
      one.handle,
      one.name,
    ]),
  );
  const kept = traceKept(entry, query);
  const size = ui.more.get("trace") ?? 1;
  return [
    h(
      "div.filters",
      chooser("only", "Show", query.get("only"), [
        ["", "calls and callbacks"],
        ["call", "calls"],
        ["callback", "callbacks"],
        ["exception", "exceptions"],
      ]),
      chooser("group", "Of", query.get("group"), [["", "every group"], ...Object.entries(GROUPS)]),
      h("button", { type: "button", "data-do": "pause" }, ui.paused ? "Resume" : "Pause"),
      h("button", { type: "button", "data-do": "save", "data-what": "trace" }, "Save"),
      h("span.quiet", `${plain(kept.length)} kept`),
      entry.dropped ? h("span.tone-wait", `${entry.dropped} records missed`) : null,
    ),
    kept.length
      ? h(
          "table.stack",
          heads("Time", "From", "Service", "Content", "#Took"),
          h(
            "tbody",
            kept.slice(0, size * 100).map((record) => traced(record, m, who, names)),
          ),
        )
      : h("p.empty", entry.records.length ? "Nothing matches." : "Waiting for the next call."),
    kept.length > size * 100
      ? h("p.more", h("button", { type: "button", "data-do": "more", "data-list": "trace" }, "Show more"))
      : null,
  ];
}

function traceKept(entry, query) {
  const only = query.get("only");
  const wantedGroup = query.get("group");
  return (ui.paused ?? entry.records).filter(
    (record) =>
      (!only || (only === "exception" ? record.exception : record.kind === only)) &&
      (!wantedGroup || group(record.service) === wantedGroup),
  );
}

function traced(record, m, who, names) {
  const said = record.arguments ?? {};
  const { handle } = said.object ?? {};
  const target = handle
    ? link(
        to("federations", who.federation, "objects", handle),
        names.get(handle) ?? said.name ?? `object ${handle}`,
      )
    : said.class
      ? h("span", wrap(short(said.class)), said.name ? ` ${said.name}` : "")
      : null;
  const values = { ...said.values, ...said.parameters };
  const words = said.debug ? gist(said, m.info?.time_representation) : "";
  return h(
    "tr",
    { "data-key": `r${record.seq}` },
    h("td.nowrap", instant(record.time)),
    h(
      "td.quiet.nowrap",
      { "data-l": "From" },
      record.kind === "call" ? (m.by.get(who.federate)?.name ?? "federate") : "RTI",
    ),
    h("td", { "data-l": "Service" }, record.service.replace(/([a-z])([A-Z])/g, "$1 $2")),
    h(
      "td.wide.value",
      record.exception ? h("p.tone-bad", `${record.exception.kind}: ${record.exception.message}`) : null,
      target || said.timestamp
        ? h("p.quiet", target, said.timestamp ? ` at ${text(said.timestamp)}` : "")
        : null,
      Object.keys(values).length ? named(values) : null,
      words.length > 160
        ? h("details", h("summary", h("code", `${words.slice(0, 140)}…`)), h("code", words))
        : words
          ? h("code", words)
          : null,
    ),
    h(
      "td.num",
      { "data-l": "Took" },
      record.duration_us === undefined ? dash() : `${plain(record.duration_us)} µs`,
    ),
  );
}

/* Trace rules */

const matchesRule = (rule, federation, name, type) =>
  (!rule.federation || rule.federation === federation) &&
  (!rule.federate_name || rule.federate_name === name) &&
  (!rule.federate_type || rule.federate_type === type);

function traceRules(query) {
  const place = "trace-rules";
  const rules = use("listTraceRules", {}, ALL, 3);
  title("Trace rules");
  const any = (words) => words || h("span.quiet", "any");
  const what = ({ services = [], callbacks }) => [
    services.length
      ? services.map((one) => GROUPS[one.replace("group:", "")] ?? one).join(", ")
      : "every service",
    callbacks ? "" : ", without callbacks",
  ];
  const federation = query.get("federation");
  return [
    h(
      "div.head",
      h("p.up", federation ? link(to("federations", federation), federation) : link("#/", "Overview")),
      h("h1", "Trace rules"),
    ),
    h(
      "p.empty",
      "A rule traces each federate that matches it from its Join Federation Execution on, so that its first calls are there, also when it is started again. The rules last as long as the server.",
    ),
    h(
      "section",
      header(h("h2", "Armed")),
      !rules
        ? missing("listTraceRules", {}, ALL)
        : rules.items.length
          ? h(
              "table.stack",
              heads("Federation", "Federate name", "Federate type", "Traces", "To", ""),
              h(
                "tbody",
                rules.items.map((rule) =>
                  h(
                    "tr",
                    { "data-key": rule.id },
                    h("td", any(rule.federation)),
                    h("td", { "data-l": "Name" }, any(rule.federate_name)),
                    h("td", { "data-l": "Type" }, any(rule.federate_type)),
                    h("td", { "data-l": "Traces" }, what(rule.config)),
                    h(
                      "td",
                      { "data-l": "To" },
                      rule.config.destination === "stream"
                        ? "the page"
                        : rule.config.destination === "file"
                          ? "files"
                          : "both",
                    ),
                    h(
                      "td",
                      h(
                        "button",
                        {
                          type: "button",
                          "data-do": "rule-off",
                          "data-rule": rule.id,
                          "data-place": place,
                          disabled: !admin(),
                        },
                        "Remove",
                      ),
                    ),
                  ),
                ),
              ),
            )
          : h("p.empty", "None."),
    ),
    h(
      "section",
      header(h("h2", "Arm another")),
      h(
        "form.trace",
        { "data-key": `rule ${query}`, "data-do": "rule", "data-place": place, autocomplete: "off" },
        h(
          "fieldset",
          h("legend", "Federates ", h("span.quiet", "(empty: any)")),
          h(
            "div.files.always",
            [
              ["federation", "Federation", federation],
              ["federate_name", "Federate name", query.get("name")],
              ["federate_type", "Federate type", null],
            ].map(([id, label, value]) =>
              h(
                "label",
                `${label} `,
                h("input", { name: id, value: value ?? "", spellcheck: "false", disabled: !admin() }),
              ),
            ),
          ),
        ),
        traceFields(),
        h(
          "p.buttons",
          h("button", { disabled: !admin() }, "Arm"),
          admin() ? null : h("span.quiet", "administrator only"),
        ),
      ),
      note(place),
    ),
  ];
}

/* ---------- Session ---------- */

function session(id) {
  const one = use("getSession", { id }, {}, 2);
  title(`Session ${id}`);
  if (!one)
    return [
      h("div.head", h("h1", "Session ", h("span.mono", id))),
      problem("getSession", { id })?.status === 404
        ? verdictBox({ tone: "idle", title: "This session is over" })
        : missing("getSession", { id }),
    ];
  const { federate: joined, configuration, counters, queue } = one;
  return [
    h(
      "div.head",
      h("p.up", link("#/", "Overview")),
      h("h1", "Session ", h("span.mono", id)),
      joined
        ? facts(
            ["federate", federateLink(joined.federation, joined)],
            ["of", link(to("federations", joined.federation), joined.federation)],
          )
        : facts(["", "no federate joined"]),
      tools(
        deed("End…", {
          "data-ask": "closeSession",
          "data-session": id,
          "data-name": joined?.name,
          "data-federation": joined?.federation,
          "data-federate": joined?.handle,
        }),
      ),
    ),
    h(
      "div.two",
      h(
        "section",
        header(h("h2", "Connection")),
        h(
          "dl.kv",
          definitions(
            ["State", one.state],
            ["From", one.peer],
            ["To", one.local],
            ["Transport", one.transport],
            ["Opened", one.opened_at ? clock(one.opened_at) : null],
            ["Last message", contact(one)],
            ["Credentials", configuration?.credentials_type ?? "none"],
            ["Configuration name", configuration?.configuration_name || null],
            ["RTI address it was given", configuration?.rti_address || null],
            ["Additional settings", configuration?.additional_settings || null],
          ),
        ),
      ),
      h(
        "section",
        header(h("h2", "Volume")),
        h(
          "dl.kv.figs",
          definitions(
            ...[
              ["Calls", "calls"],
              ["Callbacks", "callbacks"],
              ["Callback answers", "callback_responses"],
              ["Messages in", "messages_in"],
              ["Messages out", "messages_out"],
              ["Octets in", "bytes_in"],
              ["Octets out", "bytes_out"],
              ["Heartbeats", "heartbeats_in"],
              ["Resumed", "resumes"],
            ].map(([label, name]) => [label, plain(counters[name])]),
            ["Callbacks waiting", plain(queue.callbacks_waiting)],
            ["Octets waiting", plain(queue.bytes_waiting)],
            ["Sent, not answered", plain(queue.callbacks_awaiting_response)],
          ),
        ),
      ),
    ),
  ];
}

/* ---------- Server ---------- */

const SOURCES = {
  rid: "RID file",
  environment: "environment",
  command_line: "command line",
  api: "this API",
};

function setting(held) {
  if (!held) return h("span.quiet", "not set");
  const [kind, what] = Object.entries(held)[0] ?? [];
  if (kind === "flag") return what ? "yes" : "no";
  if (kind === "integer") return plain(what);
  if (kind === "number") return decimal(what);
  if (kind === "texts") return what.items.length ? what.items.join(", ") : h("span.quiet", "empty");
  if (kind === "map")
    return (
      Object.entries(what.entries)
        .map(([a, b]) => `${a}: ${b}`)
        .join(", ") || h("span.quiet", "empty")
    );
  return what || h("span.quiet", "empty");
}

function server(tab, query) {
  const one = use("getServer", {}, {}, 2);
  if (!one) return [missing("getServer")];
  title(`Server – ${one.name}`);
  const bodies = { settings: serverSettings, log: serverLog };
  return [
    h(
      "div.head",
      h("h1", one.name),
      facts(["MicroRTI", one.version], ["up", span(one.uptime_seconds)], ["log level", one.log_level]),
      tools(deed("Stop…", { "data-ask": "shutdown", "data-name": one.name })),
    ),
    tabs("Server", tab, [
      ["", "Server", to("server")],
      ["settings", "Settings", to("server", "settings")],
      ["log", "Event log", to("server", "log")],
    ]),
    (bodies[tab] ?? serverNow)(one, query),
  ];
}

function serverNow(one) {
  const env = use("getEnvironment", {}, {}, 60);
  const auth = use("getAuthorization", {}, {}, 60);
  return [
    h(
      "div.two",
      h(
        "section",
        header(h("h2", "Addresses")),
        h(
          "table",
          h(
            "tbody",
            one.listeners.map((door) =>
              h(
                "tr",
                h(
                  "td",
                  door.transport.startsWith("admin") ? "administration" : `federates, ${door.transport}`,
                ),
                h("td.mono", door.endpoint),
              ),
            ),
          ),
        ),
      ),
      h(
        "section",
        header(h("h2", "Since it started")),
        h(
          "dl.kv.figs",
          definitions(
            ["Started", clock(one.started_at)],
            ["Sessions opened", plain(one.totals.sessions_opened)],
            ["Sessions lost", plain(one.totals.sessions_lost)],
            ["Calls", plain(one.totals.calls)],
            ["Callbacks", plain(one.totals.callbacks)],
          ),
        ),
      ),
      env
        ? h(
            "section",
            header(h("h2", "Machine")),
            h(
              "dl.kv",
              definitions(
                ["Name", env.host.name],
                ["System", `${env.host.os}, ${env.host.arch}, ${env.host.cpus} processors`],
                ["Memory", env.host.memory_bytes ? `${plain(env.host.memory_bytes)} octets` : null],
                ["Addresses", env.host.addresses.join(", ")],
                ["Program", env.process.executable ? h("span.mono", env.process.executable) : null],
                [
                  "Working directory",
                  env.process.working_directory ? h("span.mono", env.process.working_directory) : null,
                ],
                ["Process", env.process.pid],
                ["User", env.process.user],
                [
                  "Memory in use",
                  env.process.resident_memory_bytes
                    ? `${plain(env.process.resident_memory_bytes)} octets`
                    : null,
                ],
                ["Built for", env.build.target],
                ["Commit", one.commit ? h("span.mono", one.commit) : null],
                ["License", one.license],
              ),
            ),
          )
        : null,
      h(
        "div",
        auth
          ? h(
              "section",
              header(h("h2", "Authorization")),
              h(
                "p",
                auth.enabled
                  ? `Federates need a password, checked by ${auth.authorizer}.`
                  : "Any federate may connect: no password is asked.",
              ),
              auth.federations_with_own_password?.length
                ? h(
                    "p.quiet",
                    `With a password of their own: ${auth.federations_with_own_password.join(", ")}`,
                  )
                : null,
            )
          : null,
        h(
          "section",
          header(h("h2", "Log of the server")),
          h(
            "form.line",
            { "data-do": "log" },
            h("label", { for: "filter" }, "Filter"),
            h("input", {
              id: "filter",
              name: "filter",
              list: "levels",
              value: one.log_level,
              spellcheck: "false",
              autocomplete: "off",
              disabled: !admin(),
            }),
            h(
              "datalist",
              { id: "levels" },
              ["error", "warn", "info", "debug", "trace", "microrti_fedpro=debug,info"].map((level) =>
                h("option", { value: level }),
              ),
            ),
            h("button", { disabled: !admin() }, "Change"),
            admin() ? null : h("span.quiet", "administrator only"),
          ),
          h("p.quiet", "A level, or one by module. The change lasts until the server stops."),
          note("log"),
        ),
        h(
          "section",
          header(h("h2", "Files")),
          h(
            "p.buttons",
            h(
              "button",
              {
                type: "button",
                "data-do": "save",
                "data-what": "dump",
                disabled: !admin(),
                title: admin() ? null : "Only an administrator may do this",
              },
              "Full state, for diagnosis",
            ),
            h("button", { type: "button", "data-do": "save", "data-what": "openapi" }, "OpenAPI document"),
            admin() ? null : h("span.quiet", "the full state: administrator only"),
          ),
          note("save"),
        ),
        h("p.more", link("#/trace-rules", "Trace rules"), " ", link("#/diagnose", "A federate cannot join?")),
      ),
    ),
  ];
}

function serverSettings() {
  const doc = use("getSettings", {}, {}, 10);
  if (!doc) return missing("getSettings");
  const rows = doc.settings.filter((row) => !ui.changed || row.source !== "default");
  return [
    h(
      "p.empty",
      "To change one, set its key in the RID file",
      doc.rid_file ? [" ", h("span.mono", doc.rid_file)] : " (this server was started without one)",
      ", or its option on the command line, and start the server again.",
    ),
    h(
      "div.filters",
      h(
        "label.check",
        h("input", { type: "checkbox", "data-ui": "changed", checked: ui.changed }),
        "Only those that are not the default",
      ),
    ),
    h(
      "table.stack",
      heads("Setting", "Value", "From"),
      h(
        "tbody",
        rows.map((row) =>
          h(
            "tr",
            { "data-key": row.key },
            h("td", h("span.mono", row.key)),
            h("td", { "data-l": "Value" }, setting(row.value)),
            h("td", { "data-l": "From" }, SOURCES[row.source] ?? h("span.quiet", "default")),
          ),
        ),
      ),
    ),
  ];
}

/* Event log */

const EVENT_KINDS = {
  Federations: [
    "federation_created",
    "federation_destroyed",
    "federate_joined",
    "federate_resigned",
    "federate_lost",
    "sync_point_registered",
    "sync_point_synchronized",
  ],
  Sessions: [
    "session_opened",
    "session_closed",
    "session_inactive",
    "session_resumed",
    "session_lost",
    "connect_refused",
  ],
  "Saves and restores": [
    "save_requested",
    "save_completed",
    "save_failed",
    "restore_requested",
    "restore_completed",
    "restore_failed",
  ],
  "FOM modules": ["fom_url_read", "fom_url_failed"],
  Exceptions: ["service_exception"],
  Server: [
    "server_started",
    "server_stopping",
    "log_filter_changed",
    "tls_handshake_failed",
    "protocol_error",
    "origin_refused",
  ],
  Administration: ["admin_action", "access_refused", "diagnostic_report"],
};

const logFilter = (query) =>
  Object.fromEntries(
    ["level", "kind", "federation", "federate", "session", "host"].map((name) => [name, query.get(name)]),
  );

function serverLog(one, query) {
  const filter = logFilter(query);
  const found = pages("listEvents", {}, filter, 2, 100);
  const error = problem("listEvents", {}, found.first);
  const federations = use("listFederations", {}, ALL, 30)?.items ?? [];
  const rows = filter.federation ? (overviewOf(filter.federation)?.time ?? []) : [];
  const search = ui.search.trim().toLowerCase();
  const kept = found.items.filter((event) => !search || JSON.stringify(event).toLowerCase().includes(search));
  return [
    h(
      "div.filters",
      h("input", {
        type: "search",
        id: "search",
        "aria-label": "Find in the events read",
        placeholder: "Find",
        "data-ui": "search",
        value: ui.search,
      }),
      chooser("level", "Level", filter.level, [
        ["", "all"],
        ["warn", "warnings and errors"],
        ["error", "errors"],
      ]),
      chooser("kind", "Kind", filter.kind, [
        ["", "all"],
        ...Object.entries(EVENT_KINDS).flatMap(([label, kinds]) => [
          [kinds.join(","), label],
          ...(kinds.length > 1 ? kinds.map((kind) => [kind, ` – ${spaced(kind)}`]) : []),
        ]),
      ]),
      chooser("federation", "Federation", filter.federation, [
        ["", "all"],
        ...federations.map(({ name }) => [name, name]),
      ]),
      filter.federation || filter.federate
        ? chooser("federate", "Federate", filter.federate, [
            ["", "all"],
            ...rows.map((row) => [row.handle, row.name]),
          ])
        : null,
      field("host", "Address", filter.host, "any"),
      field("session", "Session", filter.session, "any"),
      h("button", { type: "button", "data-do": "save", "data-what": "log" }, "Save"),
    ),
    error ? missing("listEvents", {}, found.first) : null,
    kept.length
      ? h(
          "table.stack",
          heads("Time", "Federation", "Federate", "Event", "From", "Session"),
          h(
            "tbody",
            kept.map((event) =>
              h(
                "tr",
                { "data-key": event.seq },
                h(
                  "td.nowrap",
                  h(
                    "span.tag",
                    event.level === "info" ? null : eventMark(event),
                    link(to("events", event.seq), clock(event.time)),
                  ),
                ),
                h(
                  "td.name",
                  { "data-l": "Federation" },
                  event.federation ? link(to("federations", event.federation), event.federation) : dash(),
                ),
                h(
                  "td.name",
                  { "data-l": "Federate" },
                  event.federate && event.federation && event.federate.handle !== undefined
                    ? federateLink(event.federation, event.federate)
                    : (event.federate?.name ?? dash()),
                ),
                h(
                  "td.wide",
                  upper(event.message),
                  event.hint ? h("p.quiet", quoted(upper(event.hint))) : null,
                ),
                h("td.nowrap", { "data-l": "From" }, event.host ?? dash()),
                h(
                  "td",
                  { "data-l": "Session" },
                  event.session
                    ? link(to("sessions", event.session), h("span.mono", event.session.slice(0, 6)))
                    : dash(),
                ),
              ),
            ),
          ),
        )
      : error
        ? null
        : h("p.empty", found.loading ? "Reading…" : "No event matches."),
    moreButton(found),
  ];
}

/** One event, with everything the server kept of it. */
function eventAlone(seq) {
  const one = use("getEvent", { seq }, {}, Infinity);
  title(`Event ${seq}`);
  const top = h("p.up", link("#/server/log", "Event log"));
  if (!one) return [h("div.head", top, h("h1", `Event ${seq}`)), missing("getEvent", { seq })];
  const details = Object.values(one.details ?? {})[0] ?? {};
  const shownDetail = (what) =>
    what !== null && typeof what === "object"
      ? h("pre.doc.small", document.createTextNode(legibleLines(JSON.stringify(what, null, 2))))
      : String(what);
  const joining = one.federation && /JoinFederationExecution/.test(one.message);
  return [
    h(
      "div.head",
      top,
      h("h1", upper(spaced(one.kind))),
      facts(["", `${clock(one.time)}`], ["level", one.level], ["number", one.seq]),
    ),
    verdictBox({
      tone: one.level === "info" ? "idle" : grave(one) ? "bad" : "wait",
      title: upper(one.message),
      why: one.hint ? quoted(`${upper(one.hint)}.`) : null,
    }),
    h(
      "section",
      h(
        "dl.kv",
        definitions(
          ["Federation", one.federation ? link(to("federations", one.federation), one.federation) : null],
          [
            "Federate",
            one.federate
              ? one.federation && one.federate.handle !== undefined
                ? federateLink(one.federation, one.federate)
                : one.federate.name
              : null,
          ],
          ["From", one.host],
          ["Session", one.session ? link(to("sessions", one.session), h("span.mono", one.session)) : null],
          ["Time", one.time],
          ...Object.entries(details).map(([name, what]) => [upper(spaced(name)), shownDetail(what)]),
          ["From a terminal", one.command ? h("code", one.command) : null],
        ),
      ),
    ),
    joining
      ? h("p.more", link(toChosen("#/diagnose", { federation: one.federation }), "Why can it not join?"))
      : null,
  ];
}

/* ---------- Diagnosis of a join ---------- */

function diagnose(query) {
  const name = query.get("federation") ?? "";
  const seen = use("getOverview", {}, {}, 5);
  title("A federate cannot join");
  const told = ui.diagnosis;
  return [
    h("div.head", h("p.up", link("#/", "Overview")), h("h1", "A federate cannot join")),
    h(
      "form.line",
      { "data-do": "diagnose" },
      h("label", { for: "joined" }, "Federation it joins"),
      h("input", {
        id: "joined",
        name: "federation",
        value: name,
        list: "federations",
        required: true,
        spellcheck: "false",
        autocomplete: "off",
      }),
      h(
        "datalist",
        { id: "federations" },
        (seen?.federations ?? []).map((one) => h("option", { value: one.federation.name })),
      ),
      h("button", "Look for the reason"),
    ),
    note("diagnose"),
    told ? diagnosis(told) : null,
  ];
}

function diagnosis(report) {
  const doing = report.save_in_progress ?? report.restore_in_progress;
  return [
    h(
      "section",
      header(
        h("h2", report.findings.length ? "What can stop it" : "Nothing stops a join"),
        h("p", report.federation),
      ),
      report.findings.length
        ? h(
            "ul.points",
            report.findings.map((one) => h("li", upper(one))),
          )
        : h("p.empty", "The federation execution is there, and no save or restore is in progress."),
    ),
    h(
      "section",
      h(
        "dl.kv",
        definitions(
          [
            "Federation execution",
            report.federation_exists
              ? `there, ${count(report.joined_federates ?? 0, "federate")} joined`
              : "not there",
          ],
          ["In progress", doing ? `${report.save_in_progress ? "save" : "restore"} ${doing.label}` : null],
          [
            "Password",
            report.authorization
              ? report.authorization.enabled
                ? `asked, ${report.authorization.federation_has_own_password ? "its own" : "the one of the server"}`
                : "not asked"
              : null,
          ],
          [
            "Reading FOM modules",
            report.reading_fom_urls.length
              ? report.reading_fom_urls.map((one) =>
                  h("p", one.urls.join(", "), `, for ${round(one.elapsed_seconds)}`),
                )
              : null,
          ],
          ["Reading FOM modules elsewhere", report.calls_reading_fom_urls_elsewhere || null],
        ),
      ),
    ),
    report.recent_join_exceptions.length
      ? h(
          "section",
          header(h("h2", "Joins that failed lately")),
          h(
            "ul.events",
            report.recent_join_exceptions.map((one) => eventLine(one, true)),
          ),
        )
      : null,
  ];
}

/* ---------- What the administrator does ---------- */

const RESIGN = {
  cancel_then_delete_then_divest: [
    "Cancel Then Delete Then Divest",
    "cancels its acquisitions, deletes the objects it may delete, gives up the rest",
  ],
  delete_objects_then_divest: [
    "Delete Objects Then Divest",
    "deletes the objects it may delete, gives up the rest",
  ],
  delete_objects: ["Delete Objects", "deletes the objects it may delete"],
  unconditionally_divest_attributes: [
    "Unconditionally Divest Attributes",
    "gives up every attribute it owns",
  ],
  cancel_pending_ownership_acquisitions: [
    "Cancel Pending Ownership Acquisitions",
    "cancels its acquisitions",
  ],
  no_action: ["No Action", "fails when the federate still owns or acquires something"],
};

/** The resign action to choose: none is chosen in advance. */
function resignChoice(directive, whose = "it owns") {
  return h(
    "fieldset",
    h("legend", `What becomes of what ${whose} (4.12)`),
    Object.entries(RESIGN).map(([id, [label, says]]) =>
      h(
        "label.choice",
        h("input", {
          type: "radio",
          name: "resign_action",
          value: id,
        }),
        h(
          "span",
          h("b", label),
          h("small", says, id === directive ? ". This is what the RTI does when it loses a federate" : ""),
        ),
      ),
    ),
  );
}

const typeName = (name) =>
  h(
    "label.typed",
    "Type ",
    h("b", name),
    " to confirm ",
    h("input", { name: "typed", spellcheck: "false", autocomplete: "off" }),
  );
const typed = (name, { typed: words = "" }) => words === name || real(words) === real(name);

/* What a question is about may be gone while the box is open, and another thing have its name or handle. */

const GONE = " Nothing was done: look again.";

/** Reads something again, for the box and for the screen behind it. */
async function look(id, args, query = {}) {
  const answer = await read(id, args, { query });
  learn({ where: address(id, args, query), id, args }, answer);
  return answer.data;
}

/** What the server said of something since the box looked at it: `{ data }` or `{ error }`, or nothing yet. */
function heard(seenAt, id, args, query = {}, every = 1) {
  use(id, args, query, every);
  const had = cache.get(address(id, args, query));
  return had && had.at >= seenAt ? had : {};
}

function federationGone({ federation, created }, seenAt) {
  const { data: one, error } = heard(seenAt, "getFederation", { federation });
  if (error?.status === 404) return [federation, " is not there any more.", GONE];
  if (one && created && one.created_at !== created)
    return [federation, " was destroyed, and another one of this name created.", GONE];
  return null;
}

function federateGone({ federation, federate: handle, name, created, joined }, seenAt) {
  const lost = federationGone({ federation, created }, seenAt);
  if (lost) return lost;
  const { data: one, error } = heard(seenAt, "getFederate", { federation, federate: handle });
  if (error?.status === 404) return [name, " is not joined any more.", GONE];
  if (one && one.name !== name)
    return [name, " has left: the handle ", handle, " is the one of ", one.name, " now.", GONE];
  if (one && joined && one.joined_at !== joined)
    return [name, " has left, and another federate of this name joined.", GONE];
  return null;
}

function sessionGone({ session: id, federation, federate: handle }, seenAt) {
  const { data: one, error } = heard(seenAt, "getSession", { id }, {}, 2);
  if (error?.status === 404) return ["This session is over.", GONE];
  if (!one || (one.federate?.federation === federation && one.federate?.handle === handle)) return null;
  return one.federate
    ? [one.federate.name, " of ", one.federate.federation, " is joined on this session now.", GONE]
    : ["No federate is joined on this session any more.", GONE];
}

function serverGone({ started }, seenAt) {
  const { data: one } = heard(seenAt, "getServer", {}, {}, 2);
  if (!one || one.started_at === started) return null;
  return ["The server was started again.", GONE];
}

const another = (message) => refusal(`${message}: nothing is done`, 409, "conflict");

const sameFederate = async ({ federation, federate: handle, name }) => {
  const { data } = await read("getFederate", { federation, federate: handle });
  if (data.name !== name) throw another(`federate ${handle} is not ${name} any more`);
};

const sameFederation = async ({ federation, created }) => {
  const { data } = await read("getFederation", { federation });
  if (created && data.created_at !== created) throw another(`${federation} was created again`);
};

/**
 * Does something to what the reader saw, and to nothing that took its place: `options`, for the server,
 * says which one is meant. A server that does not know how yet is asked first which one is there (`same`),
 * and gets the `plain` options; so is one that cannot be told, for a name too long.
 */
async function surely(id, args, options, plain, same) {
  if (JSON.stringify(options).length < 20000) {
    try {
      return await read(id, args, options);
    } catch (error) {
      if (error.status !== 400 || !/unknown (field|parameter)/.test(error.message)) throw error;
    }
  }
  await same();
  return read(id, args, plain);
}

const trace = (seen, config) =>
  surely(
    "setTrace",
    { federation: seen.federation, federate: seen.federate },
    { body: { ...config, federate_name: real(seen.name) } },
    { body: config },
    () => sameFederate(seen),
  );

// Each: what the box says, when it may be confirmed, what is done and what is said then. `args` tells what
// it is about, as the reader saw it; `values`, what the form holds.
const QUESTIONS = {
  resign: {
    seen: async ({ federation, federate: handle, name }) => {
      const one = await look("getFederate", { federation, federate: handle });
      if (one.name !== name) throw refusal("another federate has its handle", 404);
      const info = await look("getFederation", { federation });
      return { created: info.created_at, joined: one.joined_at };
    },
    gone: federateGone,
    title: ({ name, federation }) => ["Resign ", name, " from ", federation, "?"],
    verb: ({ name }) => ["Resign ", name],
    body: ({ federation, federate: handle }) => {
      const one = use("getFederate", { federation, federate: handle });
      return [
        facts(
          ["handle", handle],
          one?.type ? ["type", one.type] : null,
          one?.joined_at ? ["joined", clock(one.joined_at)] : null,
          one?.peer || one?.host ? ["from", one.peer ?? one.host] : null,
        ),
        h(
          "p",
          "The RTI performs Resign Federation Execution (4.12) in its place, and tells it so. Its session stays open: it may join again.",
        ),
        resignChoice(use("getFederation", { federation }, {}, 2)?.automatic_resign_action),
      ];
    },
    ready: (args, { resign_action: action }) => Boolean(action),
    run: (args, { resign_action: action }) =>
      surely(
        "resignFederate",
        { federation: args.federation, federate: args.federate },
        { body: { resign_action: action, federate_name: real(args.name) } },
        { body: { resign_action: action } },
        () => sameFederate(args),
      ),
    done: ({ name }) => [name, " has left the federation execution."],
  },
  destroy: {
    seen: async ({ federation }) => ({
      created: (await look("getFederation", { federation })).created_at,
    }),
    gone: federationGone,
    title: ({ federation }) => ["Destroy ", federation, "?"],
    verb: ({ federation }) => ["Destroy ", federation],
    body: ({ federation }) => {
      const info = use("getFederation", { federation }, {}, 2);
      if (!info?.federates.length)
        return h("p", "The federation execution ends (4.6). No federate is joined.");
      return [
        h(
          "p",
          `${count(info.federates.length, "federate")} ${info.federates.length === 1 ? "is" : "are"} joined: `,
          list(info.federates.map((one) => h("b", one.name))),
          ". The RTI resigns each of them, then the federation execution ends (4.6).",
        ),
        resignChoice(info.automatic_resign_action, info.federates.length === 1 ? "it owns" : "they own"),
        typeName(federation),
      ];
    },
    ready: ({ federation }, values) => {
      const info = known("getFederation", { federation }, {});
      return (
        Boolean(info) &&
        (!info.federates.length || (Boolean(values.resign_action) && typed(federation, values)))
      );
    },
    run: (args, { resign_action: action }) => {
      const { federation, created } = args;
      // What the box asked, and nothing more: it does not force when it said that no federate is joined.
      const plain = action ? { force: true, resign_action: action } : {};
      return surely(
        "destroyFederation",
        { federation },
        { query: { ...plain, created_at: created } },
        { query: plain },
        () => sameFederation(args),
      );
    },
    done: ({ federation }, values, { resigned = [] }) => [
      federation,
      " is destroyed",
      resigned.length ? `, after ${count(resigned.length, "federate")} resigned.` : ".",
    ],
  },
  closeSession: {
    seen: async () => ({}),
    gone: sessionGone,
    title: () => "End this session?",
    verb: () => "End the session",
    body: ({ name, federation, federate: handle }) =>
      federation
        ? h(
            "p",
            "The federate ",
            h("b", name),
            ` (handle ${handle}) is lost to `,
            h("b", federation),
            ": the RTI resigns it as the Automatic Resign Directive says, and it cannot resume.",
          )
        : h("p", "No federate is joined on it. Its program cannot resume it: it must connect again."),
    ready: () => true,
    run: ({ session: id }) => read("closeSession", { id }),
    done: () => "The session is over.",
  },
  shutdown: {
    seen: async () => ({ started: (await look("getServer", {})).started_at }),
    gone: serverGone,
    title: ({ name }) => ["Stop ", name, "?"],
    verb: ({ name }, { grace }) => ["Stop ", name, Number(grace) > 0 ? ` in ${Number(grace)} s` : " now"],
    body: ({ name }) => {
      const seen = use("getOverview", {}, {}, 2);
      const federations = seen?.federations ?? [];
      const joined = federations.reduce((sum, one) => sum + one.federation.federates, 0);
      return [
        h(
          "p",
          federations.length
            ? [
                `${count(joined, "federate")} of ${count(federations.length, "federation execution")} lose the RTI: `,
                list(federations.map((one) => h("b", one.federation.name))),
                ". ",
              ]
            : "No federation execution is running. ",
          "This page stops with it. Only the machine of the server can start it again.",
        ),
        h(
          "label",
          "Wait first, in seconds ",
          h("input", { name: "grace", type: "number", min: 0, max: 3600, required: true, value: 0 }),
        ),
        typeName(name),
      ];
    },
    ready: ({ name }, values) => typed(name, values),
    run: async (args, { grace }) => {
      const answer = await read("shutdown", {}, { body: { grace_seconds: Number(grace) } });
      net.leaving = true;
      return answer;
    },
    done: (args, { grace }) =>
      Number(grace) ? `The server stops in ${span(Number(grace))}.` : "The server stops.",
  },
};

// The question on the screen: { kind, args, at, busy, error, done, gone }. Its answers are in the form of
// the box, and nowhere else: what is read there is what is sent.
let asked = null;

const box = () => document.getElementById("ask");

function answers() {
  const form = box().querySelector("form");
  return form ? Object.fromEntries(new FormData(form)) : {};
}

const answered = ({ kind, args, sure }) =>
  sure && QUESTIONS[kind].ready(args, answers()) && Boolean(box().querySelector("form")?.checkValidity());

function ask(kind, seen) {
  const it = { kind, args: { ...seen }, at: performance.now(), sure: false };
  asked = it;
  // What the box is about, read again now: what the screen showed may be a second old.
  QUESTIONS[kind]
    .seen(it.args)
    .then((more) => {
      Object.assign(it.args, more);
      it.sure = performance.now();
    })
    .catch((error) => {
      if (error.status === 401) return shut("ended");
      if (error.status === 404) it.gone = ["It is not there any more.", GONE];
      else it.error = error; // not known: it cannot be confirmed
    })
    .finally(renderQuestion);
  box().replaceChildren(); // nothing is left of the question before
  renderQuestion(); // the form,
  renderQuestion(); // then whether it can be sent as it is
  if (!box().open) box().showModal();
  box().querySelector("[data-first]")?.focus();
  tick();
}

function closeQuestion() {
  asked = null;
  if (box().open) box().close();
  box().replaceChildren();
}

function renderQuestion() {
  if (!asked) return;
  const question = QUESTIONS[asked.kind];
  if (asked.sure && !asked.busy && !asked.done) asked.gone ??= question.gone(asked.args, asked.sure);
  const { args, busy, error, done, gone } = asked;
  const over = done ?? gone;
  const draw = () =>
    h(
      "dialog",
      { id: "ask", "aria-labelledby": "ask-title" },
      h(
        "form",
        { "data-do": "confirm", autocomplete: "off" },
        h("h2", { id: "ask-title" }, done ? "Done" : gone ? "Not any more" : question.title(args)),
        over ? h("p", { role: "status" }, over) : question.body(args),
        error && !gone
          ? h(
              "p.note.tone-bad",
              { role: "alert" },
              icon("bad"),
              h("span", upper(error.message), error.hint ? [". ", quoted(upper(error.hint))] : null),
            )
          : null,
        h(
          "p.buttons",
          h("button", { type: "button", "data-do": "cancel", "data-first": true }, over ? "Close" : "Cancel"),
          over
            ? null
            : h(
                "button.grave",
                { type: "submit", disabled: busy || !answered(asked) },
                busy ? "…" : question.verb(args, answers()),
              ),
        ),
      ),
    );
  morph(box(), draw());
}

async function confirmQuestion() {
  const it = asked;
  // Neither a double click nor a key held down is an answer.
  if (!it || it.busy || it.done || it.gone || performance.now() - it.at < 600 || !answered(it)) return;
  const question = QUESTIONS[it.kind];
  const values = answers();
  if (twice(`confirm ${JSON.stringify([it.kind, it.args, values])}`)) return;
  Object.assign(it, { busy: true, error: null });
  renderQuestion();
  try {
    const answer = await question.run(it.args, values);
    it.done = question.done(it.args, values, answer.data ?? {});
  } catch (error) {
    if (error.status === 401) return shut("ended");
    it.error = error;
  }
  it.busy = false;
  afresh();
}

/** Reads again everything the screen shows. */
function afresh() {
  for (const had of cache.values()) had.at = -Infinity;
  render();
  tick();
}

const lately = new Map(); // what was asked lately → when

/** Whether this was asked just before: neither a double click nor a key held down asks twice. */
function twice(what) {
  const at = performance.now();
  const again = at - (lately.get(what) ?? -Infinity) < 1000;
  if (!again) lately.set(what, at);
  return again;
}

const doing = new Set(); // what is being done

/** Does something, called `what`, and says at `place` what came of it. */
async function act(place, run, words, what = place) {
  if (doing.has(what) || twice(what)) return;
  doing.add(what);
  notes.set(place, { busy: true });
  render();
  try {
    notes.set(place, { said: words(await run()) });
  } catch (error) {
    if (error.status === 401) shut("ended");
    else notes.set(place, { error });
  }
  doing.delete(what);
  afresh();
}

/* ---------- What the page gives to keep ---------- */

function give(name, words, type) {
  const url = URL.createObjectURL(new Blob([words], { type }));
  h("a", { href: url, download: name.replace(/[^\w.-]+/g, "_").slice(-150) }).click();
  setTimeout(() => URL.revokeObjectURL(url), 10000);
}

const lines = (records) =>
  records.map((record) => `${source.get(record) ?? JSON.stringify(record)}\n`).join("");

function save(what, button) {
  if (!["dump", "openapi", "modules"].includes(what) && twice(`save ${what} ${location.hash}`)) return;
  const { parts, query } = route();
  const [, federationName, , handle] = parts;
  const stamp = new Date(now).toISOString().replace(/[:.]/g, "-");
  const name = use("getServer", {}, {}, 5)?.name ?? "microrti";
  const shownFlow = () =>
    [...flows.values()].find((entry) => entry.used && entry.most > 300 && entry.id !== "streamEvents");
  if (what === "dump")
    act(
      "save",
      async () =>
        give(
          `${name}-state-${stamp}.json`,
          JSON.stringify(
            (await read("getDump", {}, { exact: true, signal: AbortSignal.timeout(120000) })).data,
            null,
            2,
          ),
          "application/json",
        ),
      () => "The full state is in your downloads.",
    );
  if (what === "openapi")
    act(
      "save",
      async () =>
        give(
          "microrti-openapi.json",
          JSON.stringify(await read("getOpenApi", {}, { exact: true }), null, 2),
          "application/json",
        ),
      () => "The document is in your downloads.",
      "openapi",
    );
  if (what === "log")
    give(
      `${name}-events-${stamp}.jsonl`,
      lines(pages("listEvents", {}, logFilter(query), 2, 100).items),
      "application/x-ndjson",
    );
  if (what === "trace")
    give(
      `${federationName}-${handle}-trace-${stamp}.jsonl`,
      lines(traceKept(shownFlow(), query)),
      "application/x-ndjson",
    );
  if (what === "traffic")
    give(
      `${federationName}-traffic-${stamp}.jsonl`,
      lines(ui.paused ?? shownFlow().records),
      "application/x-ndjson",
    );
  if (what === "modules") {
    act(
      "modules",
      async () => {
        const at = { federation: federationName };
        for (const one of (await read("listFomModules", at, { query: ALL })).data.items) {
          const module = (await read("getFomModule", { ...at, index: one.index })).data;
          give(
            `${federationName}-${one.index}-${one.designator.replace(/\.xml$/i, "")}.xml`,
            module,
            "application/xml",
          );
        }
      },
      () => "The modules are in your downloads.",
    );
  }
  if (what === "xml") {
    const [, , , kind, index] = parts;
    const doc =
      kind === "fdd"
        ? use("getFom", { federation: federationName }, { format: "xml" }, Infinity)
        : use("getFomModule", { federation: federationName, index }, {}, Infinity);
    give(
      /\.xml$/i.test(button.dataset.name)
        ? button.dataset.name
        : `${federationName}-${button.dataset.name}.xml`,
      doc,
      "application/xml",
    );
  }
}

/* ---------- The shell ---------- */

const LOGO =
  "M25,25L41,25L41,62L53,74L66,74L81,59L81,25L97,25L97,90L81,90L81,81L72,90L47,90L41,84L41,107L25,107Z";

function route() {
  const [path, query] = location.hash.slice(0, 20000).replace(/^#\/?/, "").split("?");
  try {
    const choices = [...new URLSearchParams(query ?? "")];
    return {
      parts: path.split("/").filter(Boolean).map(decodeURIComponent).map(spelled),
      query: new URLSearchParams(choices.map(([name, one]) => [name, spelled(one)])),
    };
  } catch {
    return { parts: [], query: new URLSearchParams() };
  }
}

/** Keeps a choice in the address, without a step in the history. */
function choose(name, value) {
  const [path, query] = location.hash.split("?");
  const kept = new URLSearchParams(query ?? "");
  if (value) kept.set(name, unspelled(value));
  else kept.delete(name);
  if (name === "federation") kept.delete("federate");
  history.replaceState(null, "", `${path || "#/"}${kept.size ? `?${kept}` : ""}`);
  ui.paused = null;
  render();
  tick();
}

function topBar(parts) {
  const one = use("getServer", {}, {}, 5);
  const seen = use("getOverview", {}, {}, 5);
  use("getCaller", {}, {}, 600);
  const current = parts[0] === "federations" ? parts[1] : null;
  const all = (seen?.federations ?? []).map(({ federation: { name } }) => {
    const tone = safely(() => {
      const m = model(name);
      return m && verdict(m).tone;
    });
    return { name, tone: tone ?? "ok" };
  });
  const troubled = ({ tone }) => tone === "wait" || tone === "bad";
  // With many federations, the bar shows this one and those in trouble; the overview has them all.
  const shownOnes =
    all.length <= 6
      ? all
      : all.filter((federation) => federation.name === current || troubled(federation)).slice(0, 5);
  const tab = (where, here, ...kids) =>
    h("a", { href: where, "aria-current": here ? "page" : null }, ...kids);
  return h(
    "header.top",
    { "data-key": "top" },
    h(
      "a.brand",
      { href: "#/" },
      g("svg", { viewBox: "18.75 20 84 92", "aria-hidden": "true" }, g("path", { d: LOGO })),
      one?.name ?? "MicroRTI",
    ),
    h(
      "nav.nav",
      { "aria-label": "Main" },
      tab("#/", !parts.length, "Overview"),
      shownOnes.map(({ name, tone }) =>
        h(
          "a",
          {
            href: to("federations", name),
            "data-key": name,
            "aria-current": name === current ? "page" : null,
          },
          h("span.name", name),
          tone === "wait" || tone === "bad"
            ? icon(tone, tone === "bad" ? "bad" : "warn", tone === "bad" ? "a federate is lost" : "waiting")
            : null,
        ),
      ),
      all.length > shownOnes.length ? h("a", { href: "#/" }, `${all.length - shownOnes.length} more`) : null,
      tab(to("server"), parts[0] === "server", "Server"),
    ),
    unseen(),
    net.state === "old"
      ? h("p.live.bad", icon("bad"), "No answer")
      : h("p.live", net.state === "live" ? `as of ${clock(new Date(now).toISOString())}` : ""),
    h(
      "details.me",
      h(
        "summary",
        { title: "How you are signed in" },
        door.role === "reader" ? "Reader" : door.role === "admin" ? "Administrator" : "…",
      ),
      h(
        "div",
        h(
          "p",
          door.role === "reader"
            ? "You may look at everything and change nothing."
            : "You may look at everything and act on the RTI.",
        ),
        door.expires ? h("p.quiet", `Until ${clock(door.expires)}, or until the server stops.`) : null,
        h(
          "p.buttons",
          h("button", { type: "button", "data-do": "theme" }, "Light or dark"),
          "Notification" in window && isSecureContext
            ? h(
                "button",
                { type: "button", "data-do": "notify" },
                alerting() ? "Stop the notifications" : "Notify me of trouble",
              )
            : null,
          h("button", { type: "button", "data-do": "leave" }, "Sign out"),
        ),
        h(
          "p.quiet",
          h(
            "a",
            { href: "https://microrti.org/docs/", target: "_blank", rel: "noopener noreferrer" },
            "Documentation of MicroRTI",
          ),
          ", on the Internet",
        ),
      ),
    ),
  );
}

/** What went wrong since the reader last looked. */
function unseen() {
  if (ui.seen === undefined) return null;
  const fresh = events(
    { limit: 200 },
    (event) => event.level !== "info" && BigInt(event.seq) > BigInt(ui.seen),
  );
  if (!fresh.length) return null;
  return h(
    "a.unseen-ones",
    { href: "#/server/log?level=warn", "data-do": "seen" },
    icon("wait", "warn"),
    `${count(fresh.length, "warning")} since ${clock(ui.seenAt)}`,
  );
}

function screen() {
  if (net.state === "asked" || net.state === "blocked") return alone();
  if (net.ticket && net.busy) {
    title("Signing in – MicroRTI");
    return h(
      "main.alone",
      { id: "main", tabindex: -1 },
      h("h1", "Signing in"),
      h("p", "The server has too much to do at the moment. This page tries again every second."),
    );
  }
  if (net.state === "old" && !cache.size) {
    title("No answer – MicroRTI");
    return h(
      "main.alone",
      { id: "main", tabindex: -1 },
      h("h1", "The server does not answer"),
      h("p", `Nothing answers at ${location.host}. It may be stopped, or starting.`),
      h("p.quiet", "This page tries again every second."),
    );
  }
  const { parts, query } = route();
  const [area, first, kind, second, third] = parts;
  const here = safely(
    () => screens(area, first, kind, second, third, query),
    () => ({ body: broken(parts) }),
  );
  const last = net.leaving
    ? "The server has stopped, as you asked."
    : `The server has not answered since ${clock(new Date(net.since).toISOString())}.`;
  return [
    topBar(parts),
    h(
      `div.page${here.side ? "" : ".plain"}${net.state === "old" ? ".old" : ""}`,
      { "data-key": "page" },
      h(
        "main.main",
        { id: "main", tabindex: -1 },
        net.state === "old"
          ? h("p.alert", { role: "alert" }, icon("bad"), `${last} What follows is what it said last.`)
          : null,
        here.body,
      ),
      here.side,
    ),
  ];
}

function screens(area, first, kind, second, third, query) {
  const isHandle = /^\d+$/;
  if (area === "federations" && first && !reachable(first))
    return {
      body: unreachable(first),
      side: rail("Events of this federation", {}, (one) => about(one.federation, first)),
    };
  if (area === "federations" && first) {
    if (problem("getFederation", { federation: first }, {})?.status === 404) return { body: absent(first) };
    if (kind === "federates" && isHandle.test(second ?? "")) {
      const handle = Number(second);
      return {
        body: federate(first, handle, third ?? "", query),
        side: rail(
          "Events of this federate",
          { federation: first, federate: handle },
          (one) => about(one.federation, first) && one.federate?.handle === handle,
          false,
        ),
      };
    }
    if (kind === "objects")
      return { body: objects(first, isHandle.test(second ?? "") ? second : null, query) };
    if (kind === "traffic") return { body: traffic(first, query) };
    if (kind === "fom" && second) return { body: fomDocument(first, second, third) };
    if (kind === "fom") return { body: fom(first) };
    return {
      body: federation(first),
      side: rail(`Events of ${first}`, { federation: first }, (one) => about(one.federation, first)),
    };
  }
  if (area === "server") return { body: server(first ?? "", query) };
  if (area === "events" && isHandle.test(first ?? "")) return { body: eventAlone(first) };
  if (area === "sessions" && first)
    return {
      body: session(first),
      side: rail("Events of this session", { session: first }, (one) => one.session === first),
    };
  if (area === "diagnose") return { body: diagnose(query) };
  if (area === "trace-rules") return { body: traceRules(query) };
  return { body: home(query), side: rail("Events", {}, () => true) };
}

/** Whether the page can ask for a federation execution: not by a name cut short whose rest is not known. */
const reachable = (name) =>
  addressable(name) && !(name.length > SHORT && /… \(\d+ characters/.test(name) && !longNames.has(name));

/** In place of a screen that fails: what can still be done from there. */
function broken([area, name, kind, handle]) {
  const here = area === "federations" && name;
  const one =
    here && kind === "federates" && known("getFederate", { federation: name, federate: Number(handle) });
  return [
    here ? safely(() => federationHead(name, kind)) : null,
    one
      ? tools(
          deed("Resign…", {
            "data-ask": "resign",
            "data-federation": name,
            "data-federate": handle,
            "data-name": one.name,
          }),
        )
      : null,
    verdictBox({
      tone: "bad",
      title: "This page fails to show this",
      why: "It is a defect of the page: the console of the browser says more. The rest of the page goes on.",
    }),
  ];
}

/** The page without the server: it wants a token, or wants nothing of this page. */
function alone() {
  title("MicroRTI");
  if (net.state === "blocked") {
    return h(
      "main.alone",
      { id: "main", tabindex: -1 },
      h("h1", "The server refuses this page"),
      h("p", `${upper(net.error.message)}.`),
      net.error.hint ? h("p.quiet", quoted(upper(net.error.hint))) : null,
    );
  }
  const why = {
    stale: [
      upper(net.error?.message ?? ""),
      ". ",
      net.error?.hint ? quoted(`${upper(net.error.hint)}.`) : null,
    ],
    ended:
      "You were signed in, and are no more: the server has started again, the time is over, or the link " +
      "that opened this page was used once more.",
    wrong: "The server does not know this token.",
    busy: "The server has too much to do. Try again in a moment.",
  }[net.why];
  return h(
    "main.alone",
    { id: "main", tabindex: -1 },
    h("h1", "Sign in"),
    why ? h("p.refused", { role: "alert" }, why) : null,
    h("p", "On the machine of the server, ", h("code", "microrti-cli page"), " opens this page signed in."),
    h("p", "Or give a token: the administrator's, or the reader's to look without touching."),
    h(
      "form",
      { "data-do": "enter" },
      h("label", { for: "token" }, "Token"),
      h("input", {
        id: "token",
        name: "token",
        type: "password",
        autocomplete: "off",
        spellcheck: "false",
        required: true,
        "aria-invalid": net.why === "wrong" ? "true" : null,
      }),
      h("button", { disabled: net.entering }, "Sign in"),
    ),
    h("p.quiet", "This tab forgets it when it is closed."),
  );
}

let shownAt = null;

function render() {
  wanted.clear();
  for (const entry of flows.values()) entry.used = false;
  if (net.state !== "asked" && net.state !== "blocked") flow("streamEvents", {}, {}, { resume: true });
  morph(document.getElementById("app"), h("div", { id: "app" }, screen()));
  renderQuestion();
  for (const [where, entry] of flows) {
    if (entry.used) continue;
    entry.stop?.abort();
    if (!entry.last || !where.includes("/trace/")) flows.delete(where); // a trace goes on where it was left
  }
  for (const [where, had] of cache)
    if (!wanted.has(where) && performance.now() - had.at > 60000) cache.delete(where);
  const here = location.hash.split("?")[0];
  if (shownAt !== null && shownAt !== here) scrollTo(0, 0);
  shownAt = here;
  safely(alarm);
}

/* ---------- Notifications, when somebody asks for them ---------- */

const ALERTS = "microrti.alerts";
let told = new Set();

function alerting() {
  try {
    return localStorage.getItem(ALERTS) === "on" && Notification.permission === "granted";
  } catch {
    return false;
  }
}

async function askAlerts() {
  const on = !alerting() && (await Notification.requestPermission()) === "granted";
  try {
    localStorage.setItem(ALERTS, on ? "on" : "off");
  } catch {
    // Not kept: no notification.
  }
  render();
}

/** Tells, once, what went wrong while the page was not looked at. */
function alarm() {
  if (!alerting() || !document.hidden) return;
  const troubles = events(
    { limit: 200 },
    (event) => /^(federate_lost|save_failed|restore_failed)$/.test(event.kind) && event.time > ui.seenAt,
  ).map((event) => [`event ${event.seq}`, event.federation ?? "MicroRTI", upper(event.message)]);
  for (const {
    federation: { name },
  } of use("getOverview", {}, {}, 5)?.federations ?? []) {
    const m = model(name);
    if (m?.held && m.still > 30)
      troubles.push([
        `held ${name} ${m.holders[0]?.handle}`,
        name,
        m.holders.length ? `Held back by ${m.holders[0].name}` : "Logical time stands still",
      ]);
  }
  for (const [id, where, words] of troubles) {
    if (told.has(id)) continue;
    told.add(id);
    new Notification(legible(where), { body: legible(words), tag: id });
  }
}

/* ---------- Every listener, on the document ---------- */

addEventListener("hashchange", () => {
  const ticket = takeTicket();
  if (ticket) Object.assign(net, { ticket, ticketAt: performance.now(), state: "start" });
  closeQuestion();
  Object.assign(ui, { search: "", paused: null, diagnosis: null });
  ui.more.clear();
  notes.clear();
  render();
  tick();
});

document.addEventListener("visibilitychange", () => {
  if (document.hidden) {
    const [newest] = events({ limit: 200 });
    if (newest) Object.assign(ui, { seen: newest.seq, seenAt: new Date(now).toISOString() });
    if (!alerting()) closeFlows();
  } else {
    told = new Set();
    render();
    tick();
  }
});

document.addEventListener("input", (event) => {
  const { target } = event;
  if (target.dataset.ui) {
    ui[target.dataset.ui] = target.type === "checkbox" ? target.checked : target.value;
    render();
  } else if (target.closest("#ask")) {
    renderQuestion();
  }
});

document.addEventListener("change", ({ target }) => {
  if (target.dataset.query) choose(target.dataset.query, target.value.trim());
});

document.addEventListener("click", (event) => {
  if (!event.target.closest(".me")) document.querySelector(".me")?.removeAttribute("open");
  const button = event.target.closest("[data-do], [data-ask]");
  if (!button || button.nodeName === "FORM") return;
  const { do: what, ask: kind, federation: name, federate: handle, place } = button.dataset;
  if (kind) {
    ask(kind, { ...button.dataset, federate: handle === undefined ? undefined : Number(handle) });
    return;
  }
  switch (what) {
    case "skip":
      document.getElementById("main")?.focus();
      break;
    case "cancel":
      closeQuestion();
      break;
    case "more":
      ui.more.set(button.dataset.list, (ui.more.get(button.dataset.list) ?? 1) + 1);
      render();
      tick();
      break;
    case "save":
      save(button.dataset.what, button);
      break;
    case "notify":
      if (!twice("notify")) askAlerts();
      break;
    case "seen":
      ui.seen = undefined;
      break;
    case "leave":
      // The server forgets the token as well: the page does not wait for it.
      call("endPageToken", {}, { keepalive: true }).catch(() => {});
      shut(null);
      render();
      break;
    case "pause": {
      const entry = [...flows.values()].find(
        (one) => one.used && one.most > 300 && one.id !== "streamEvents",
      );
      ui.paused = ui.paused ? null : [...(entry?.records ?? [])];
      render();
      break;
    }
    case "trace-off":
      act(
        place,
        () => trace({ federation: name, federate: handle, name: button.dataset.name }, { enabled: false }),
        () => "The trace has stopped.",
        `${place} off`,
      );
      break;
    case "rule-off":
      act(
        place,
        () => read("removeTraceRule", { rule: button.dataset.rule }),
        () => "The rule is removed. The federates it traces already are still traced.",
        `rule ${button.dataset.rule} off`,
      );
      break;
    case "theme": {
      const { documentElement: page } = document;
      const dark = page.dataset.theme
        ? page.dataset.theme === "dark"
        : matchMedia("(prefers-color-scheme: dark)").matches;
      page.dataset.theme = dark ? "light" : "dark";
      try {
        localStorage.setItem("microrti.theme", page.dataset.theme);
      } catch {
        // Not kept.
      }
      break;
    }
    default:
  }
});

document.addEventListener("submit", (event) => {
  event.preventDefault();
  const form = event.target;
  const data = new FormData(form);
  const { do: what, place, federation: name, federate: handle, name: federateName } = form.dataset;
  switch (what) {
    case "confirm":
      confirmQuestion();
      break;
    case "enter":
      signIn(String(data.get("token")).trim());
      break;
    case "log":
      act(
        "log",
        () => read("setLogFilter", {}, { body: { filter: data.get("filter") } }),
        (answer) => `The filter is ${answer.data.filter}.`,
        `log ${data.get("filter")}`,
      );
      break;
    case "diagnose": {
      const federationName = spelled(unspelled(String(data.get("federation"))));
      choose("federation", federationName);
      act(
        "diagnose",
        async () => {
          ui.diagnosis = (await read("diagnoseJoin", { federation: federationName })).data.report;
        },
        () => null,
        `diagnose ${federationName}`,
      );
      break;
    }
    case "trace": {
      const config = traceConfig(form);
      if (event.submitter?.value === "rule") {
        act(
          place,
          () => {
            const body = { federation: real(name), federate_name: real(federateName), config };
            return read("addTraceRule", {}, { body });
          },
          () => `${federateName} will be traced each time it joins.`,
          `${place} rule ${JSON.stringify(config)}`,
        );
      } else {
        act(
          place,
          () => trace({ federation: name, federate: handle, name: federateName }, config),
          () => "The trace is on.",
          `${place} on ${JSON.stringify(config)}`,
        );
      }
      break;
    }
    case "rule": {
      const given = Object.fromEntries(
        ["federation", "federate_name", "federate_type"]
          .map((id) => [id, real(String(data.get(id) ?? ""))])
          .filter(([, value]) => value),
      );
      const body = { ...given, config: traceConfig(form) };
      act(
        place,
        () => read("addTraceRule", {}, { body }),
        () => "The rule is armed.",
        `rule ${JSON.stringify(body)}`,
      );
      break;
    }
    default:
  }
});

async function signIn(token) {
  if (net.entering) return;
  net.entering = true;
  render();
  try {
    await patiently(() => enter(token));
    Object.assign(net, { state: "start", why: null });
  } catch (error) {
    forgetToken();
    if (error.status === undefined) lose();
    else if (error.status === 401) net.why = "wrong";
    else if (error.status === 429) net.why = "busy";
    else Object.assign(net, { state: "blocked", error });
  }
  net.entering = false;
  render();
  tick();
}

// Escape closes a question; neither this event nor the next goes up to the document, hence the capture.
document.addEventListener(
  "close",
  (event) => {
    if (event.target.id !== "ask") return;
    asked = null;
    event.target.replaceChildren();
  },
  true,
);

/* The readout that follows the pointer. Everything it says is also in a table or a label. */

function readout(event) {
  const tip = document.getElementById("tip");
  const target = event.target.closest?.("[data-tip], [data-chart]");
  tip.hidden = true;
  if (!target) return;
  let words;
  if (target.dataset.tip) {
    words = JSON.parse(target.dataset.tip);
  } else {
    const box = target.getBoundingClientRect();
    const at = now - SPAN * 1000 * (1 - (event.clientX - box.left) / box.width);
    const samples = past.get(target.dataset.chart)?.samples ?? [];
    const near = samples.reduce(
      (best, one) => (!best || Math.abs(one.at - at) < Math.abs(best.at - at) ? one : best),
      null,
    );
    if (!near || Math.abs(near.at - at) > 5000) return;
    const rows = near.rows.filter((row) => row.constrained || row.regulating);
    words = [
      clock(new Date(near.at).toISOString()),
      ...rows.map((row) => `${row.name}  ${text(row.logical_time)}`),
    ];
  }
  tip.textContent = words.map(legible).join("\n");
  tip.hidden = false;
  tip.style.left = `${Math.min(event.clientX + 14, innerWidth - tip.offsetWidth - 8)}px`;
  tip.style.top = `${Math.min(event.clientY + 16, innerHeight - tip.offsetHeight - 8)}px`;
}

document.addEventListener("pointermove", readout);
document.addEventListener("pointerleave", () => {
  document.getElementById("tip").hidden = true;
});

try {
  const theme = localStorage.getItem("microrti.theme");
  if (theme) document.documentElement.dataset.theme = theme;
} catch {
  // No storage: the theme of the system.
}

/* ---------- Start ---------- */

restoreToken();
Object.assign(net, { ticket: takeTicket(), ticketAt: performance.now() });
if (!net.ticket && !door.token) net.state = "asked";
render();
tick();
setInterval(tick, 1000);
