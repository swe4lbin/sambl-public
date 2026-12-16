#!/usr/bin/env node
// How long Sambl workers orient before their first edit, read from local
// Claude Code transcripts (docs/investigations/2026-12-step-handovers.md).
//
// Read-only. It never writes to a journal or talks to a daemon: it copies
// the journal (with its -wal; a live one is fine) to SAMBL_SCRATCH_DIR or
// the temp folder, reads the copy, and reads
// <claude config>/projects/*/*.jsonl.
//
//   node scripts/measure-orientation.mjs --journal <key>.db [--workspace <name>]
//     [--plan run-N]... [--attempt attempt-N]... [--since 2026-12-01]
//     [--until 2026-12-14] [--position first|later|all] [--all-outcomes]
//     [--skip-title <regex, e.g. "^(Merge main|Resolve landing conflict)">]
//     [--rows] [--json]
//
// Matching and counting follow the booking study (run-461635, its
// docs/monorepo/session-reuse.md) so the numbers compare:
// - A transcript belongs to the attempt its first prompt names ("You are
//   Sambl worker attempt-N"); checkout folder names are recycled, so they
//   are not used. Files of one attempt are merged by message id.
// - A turn is one main-session assistant message (by message id) with
//   usage; subagent (sidechain) and synthetic messages are left out.
// - The first edit is the first Edit, Write, NotebookEdit or MultiEdit
//   call, or a Bash call that commits, redirects into a source or doc file
//   (.ts .tsx .js .cjs .md .rs .html .scss) or runs sed -i. "Turns before
//   the first edit" counts the turns before the turn that makes it. The
//   "broad" count also takes scripted writes (python or node writing a
//   file, perl -i, tee, git apply, redirects into more file types), which
//   the study's rule misses; it may also count a write to a scratch file.
// - Context at a turn is input + cache-write + cache-read tokens.
// - Brief size is the first prompt's characters, or the size it names when
//   the brief was moved to a file ("Your Sambl brief is N characters").
// - Position: "later" is a stage after another stage of its plan outside
//   its own parallel group, i.e. one that can get handovers; "first" is the
//   rest. "handover candidates" counts the earlier stages (outside its
//   group) with a succeeded attempt finished before this attempt started.

import { DatabaseSync } from "node:sqlite";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const EDIT_TOOLS = new Set(["Edit", "Write", "NotebookEdit", "MultiEdit"]);
const EDIT_BASH =
  /git commit|> *[\w./-]+\.(ts|md|rs|tsx|html|scss|cjs|js)\b|sed -i/;
// The broad rule also takes scripted writes the study's rule misses.
const BROAD_BASH =
  /git commit|git apply|sed -i|perl -p?i|\.write\(|write_text\(|writeFileSync\(|\btee\b|[^>&0-9]>>? *["']?[\w./-]+\.(ts|tsx|js|mjs|cjs|md|rs|toml|json|html|scss|css|py|ps1|sh|yml|yaml)\b/;
const WORKER_PROMPT = /You are Sambl worker (attempt-\d+)/;
const PROMPT_RUN = /Workspace run: (run-\d+)/;
const RELOCATED = /Your Sambl brief is (\d+) characters/;

function parseArgs(argv) {
  const opts = {
    plan: [],
    attempt: [],
    position: "all",
    allOutcomes: false,
    rows: false,
    json: false,
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    const value = () => {
      const v = argv[++i];
      if (v === undefined) throw new Error(`${arg} needs a value`);
      return v;
    };
    switch (arg) {
      case "--journal":
        opts.journal = value();
        break;
      case "--transcripts":
        opts.transcripts = value();
        break;
      case "--workspace":
        opts.workspace = value().toLowerCase();
        break;
      case "--plan":
        opts.plan.push(value());
        break;
      case "--attempt":
        opts.attempt.push(value());
        break;
      case "--since":
        opts.since = Date.parse(value());
        break;
      case "--until":
        opts.until = Date.parse(value()) + 24 * 3600 * 1000;
        break;
      case "--skip-title":
        opts.skipTitle = new RegExp(value(), "i");
        break;
      case "--position":
        opts.position = value();
        break;
      case "--all-outcomes":
        opts.allOutcomes = true;
        break;
      case "--rows":
        opts.rows = true;
        break;
      case "--json":
        opts.json = true;
        break;
      case "-h":
      case "--help":
        {
          const lines = fs.readFileSync(new URL(import.meta.url), "utf8").split(/\r?\n/).slice(1);
          console.log(lines.slice(0, lines.findIndex((line) => !line.startsWith("//"))).join("\n"));
        }
        process.exit(0);
        break;
      default:
        throw new Error(`unknown option ${arg}`);
    }
  }
  if (!opts.journal) throw new Error("--journal <journal .db copy> is required");
  if (!["first", "later", "all"].includes(opts.position))
    throw new Error("--position is first, later or all");
  return opts;
}

/// The journal to open: always a copy (with its -wal) in a scratch folder,
/// so neither a live daemon's journal nor the given file is ever written
/// (SQLite may checkpoint on close).
function journalCopy(file) {
  const resolved = path.resolve(file);
  const dir = path.join(process.env.SAMBL_SCRATCH_DIR || os.tmpdir(), "measure-orientation-journal");
  const target = path.join(dir, path.basename(resolved));
  if (resolved.toLowerCase() === target.toLowerCase()) return target;
  fs.mkdirSync(dir, { recursive: true });
  for (const suffix of ["", "-wal"]) {
    if (fs.existsSync(resolved + suffix)) fs.copyFileSync(resolved + suffix, target + suffix);
    else fs.rmSync(target + suffix, { force: true });
  }
  fs.rmSync(target + "-shm", { force: true });
  return target;
}

function loadJournal(file) {
  const db = new DatabaseSync(journalCopy(file));
  const rows = (table) =>
    db.prepare(`SELECT id, payload FROM ${table}`).all().map((row) => JSON.parse(row.payload));
  const names = new Map();
  for (const row of db.prepare("SELECT key, payload FROM settings").all()) {
    if (!row.key.startsWith("workspace:")) continue;
    const ws = JSON.parse(row.payload);
    if (ws.display_name) names.set(row.key.slice("workspace:root:".length), ws.display_name);
  }
  const journal = {
    runs: new Map(rows("runs").map((run) => [run.id, run])),
    stages: new Map(rows("stages").map((stage) => [stage.id, stage])),
    attempts: new Map(rows("attempts").map((attempt) => [attempt.id, attempt])),
    names,
  };
  db.close();
  return journal;
}

function workspaceOf(journal, run) {
  const root = (run.root || "").replace(/\\/g, "/").toLowerCase();
  return journal.names.get(root) || path.basename(root) || "?";
}

/// Where `attempt`'s stage sits in its plan.
function position(journal, attempt) {
  const run = journal.runs.get(attempt.run_id);
  const order = run?.pipeline?.stages || [];
  const index = order.indexOf(attempt.stage_id);
  const stage = journal.stages.get(attempt.stage_id) || {};
  if (index < 0) return { index, later: false, candidates: 0 };
  const group = stage.parallel_group || null;
  const earlier = order
    .slice(0, index)
    .map((id) => journal.stages.get(id))
    .filter((other) => other && (group === null || other.parallel_group !== group));
  const started = Number(attempt.started_at || 0);
  const candidates = earlier.filter((other) =>
    [...journal.attempts.values()].some(
      (a) =>
        a.run_id === attempt.run_id &&
        a.stage_id === other.id &&
        a.status === "succeeded" &&
        Number(a.finished_at || Infinity) < started,
    ),
  ).length;
  return { index, later: earlier.length > 0, candidates };
}

function textOf(content) {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return "";
  return content
    .filter((block) => block && block.type === "text")
    .map((block) => block.text || "")
    .join("");
}

function projectsDir(opts) {
  if (opts.transcripts) return opts.transcripts;
  const config = process.env.CLAUDE_CONFIG_DIR || path.join(os.homedir(), ".claude");
  return path.join(config, "projects");
}

/// The attempt a transcript belongs to, from its first prompt, and the
/// prompt's text; null for any other session.
function firstPrompt(file) {
  const fd = fs.openSync(file, "r");
  try {
    // The first prompt is within the first lines; read a bounded head.
    const buf = Buffer.alloc(512 * 1024);
    const n = fs.readSync(fd, buf, 0, buf.length, 0);
    for (const line of buf.subarray(0, n).toString("utf8").split("\n")) {
      let entry;
      try {
        entry = JSON.parse(line);
      } catch {
        continue;
      }
      if (entry.type !== "user" || entry.isSidechain) continue;
      const text = textOf(entry.message?.content);
      const match = WORKER_PROMPT.exec(text);
      return match ? { attempt: match[1], run: PROMPT_RUN.exec(text)?.[1], text } : null;
    }
  } finally {
    fs.closeSync(fd);
  }
  return null;
}

/// Per attempt id, its transcript files.
function findTranscripts(dir) {
  const found = new Map();
  for (const project of fs.readdirSync(dir)) {
    const projectDir = path.join(dir, project);
    let names;
    try {
      names = fs.readdirSync(projectDir);
    } catch {
      continue;
    }
    for (const name of names) {
      if (!name.endsWith(".jsonl")) continue;
      const file = path.join(projectDir, name);
      const first = firstPrompt(file);
      if (!first) continue;
      if (!found.has(first.attempt)) found.set(first.attempt, []);
      found.get(first.attempt).push({ file, run: first.run, prompt: first.text });
    }
  }
  return found;
}

function isEdit(block, rule = EDIT_BASH) {
  if (block?.type !== "tool_use") return false;
  if (EDIT_TOOLS.has(block.name)) return true;
  return block.name === "Bash" && rule.test(block.input?.command || "");
}

/// The turns of one attempt's transcripts, in order.
function measure(files) {
  const turns = new Map();
  for (const { file } of files) {
    for (const line of fs.readFileSync(file, "utf8").split("\n")) {
      if (!line) continue;
      let entry;
      try {
        entry = JSON.parse(line);
      } catch {
        continue;
      }
      if (entry.type !== "assistant" || entry.isSidechain) continue;
      const message = entry.message || {};
      if (!message.id || !message.usage || message.model === "<synthetic>") continue;
      const turn = turns.get(message.id) || { usage: message.usage, edit: false, broad: false };
      turn.usage = message.usage;
      for (const block of message.content || []) {
        if (isEdit(block)) turn.edit = true;
        if (isEdit(block, BROAD_BASH)) turn.broad = true;
      }
      turns.set(message.id, turn);
    }
  }
  const list = [...turns.values()];
  const context = (turn) =>
    (turn.usage.input_tokens || 0) +
    (turn.usage.cache_creation_input_tokens || 0) +
    (turn.usage.cache_read_input_tokens || 0);
  const firstEdit = list.findIndex((turn) => turn.edit);
  const firstBroad = list.findIndex((turn) => turn.broad);
  return {
    turns: list.length,
    turnsBeforeEdit: firstEdit < 0 ? null : firstEdit,
    turnsBeforeBroad: firstBroad < 0 ? null : firstBroad,
    contextFirst: list.length ? context(list[0]) : null,
    contextAtEdit: firstEdit < 0 ? null : context(list[firstEdit]),
    contextEnd: list.length ? context(list[list.length - 1]) : null,
  };
}

function briefChars(prompt) {
  const relocated = RELOCATED.exec(prompt);
  return relocated
    ? { chars: Number(relocated[1]), relocated: true }
    : { chars: [...prompt].length, relocated: false };
}

function quantile(values, q) {
  const sorted = values.filter((v) => v !== null && v !== undefined).sort((a, b) => a - b);
  if (!sorted.length) return null;
  const at = (sorted.length - 1) * q;
  const lo = Math.floor(at);
  const hi = Math.ceil(at);
  return Math.round(sorted[lo] + (sorted[hi] - sorted[lo]) * (at - lo));
}

function summarize(rows) {
  const stat = (key) => {
    const values = rows.map((row) => row[key]).filter((v) => v !== null);
    return { n: values.length, p25: quantile(values, 0.25), median: quantile(values, 0.5), p75: quantile(values, 0.75) };
  };
  return {
    attempts: rows.length,
    with_edit: rows.filter((row) => row.turns_before_edit !== null).length,
    turns_before_edit: stat("turns_before_edit"),
    turns_before_edit_broad: stat("turns_before_edit_broad"),
    context_at_edit: stat("context_at_edit"),
    turns: stat("turns"),
    brief_chars: stat("brief_chars"),
  };
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  const journal = loadJournal(opts.journal);
  const transcripts = findTranscripts(projectsDir(opts));
  const rows = [];
  for (let [attemptId, files] of transcripts) {
    const attempt = journal.attempts.get(attemptId);
    if (!attempt) continue;
    const run = journal.runs.get(attempt.run_id);
    if (!run) continue;
    // Another journal (a test daemon) reuses attempt ids: the prompt names
    // the plan too.
    files = files.filter((file) => !file.run || file.run === attempt.run_id);
    if (!files.length) continue;
    const stage = journal.stages.get(attempt.stage_id) || {};
    const workspace = workspaceOf(journal, run);
    const started = Number(attempt.started_at || 0);
    if (opts.workspace && !workspace.toLowerCase().includes(opts.workspace) && !(run.root || "").toLowerCase().includes(opts.workspace)) continue;
    if (opts.plan.length && !opts.plan.includes(attempt.run_id)) continue;
    if (opts.attempt.length && !opts.attempt.includes(attemptId)) continue;
    if (opts.since && started < opts.since) continue;
    if (opts.until && started >= opts.until) continue;
    if (!opts.allOutcomes && attempt.status !== "succeeded") continue;
    if (opts.skipTitle && opts.skipTitle.test(stage.title || "")) continue;
    const where = position(journal, attempt);
    if (opts.position === "later" && !where.later) continue;
    if (opts.position === "first" && where.later) continue;
    const brief = briefChars(files[0].prompt);
    const measured = measure(files);
    rows.push({
      attempt: attemptId,
      plan: attempt.run_id,
      workspace,
      stage: attempt.stage_id,
      title: stage.title || "",
      kind: stage.kind || "",
      status: attempt.status,
      started: started ? new Date(started).toISOString().slice(0, 16) : "",
      stage_index: where.index,
      later: where.later,
      handover_candidates: where.candidates,
      turns_before_edit: measured.turnsBeforeEdit,
      turns_before_edit_broad: measured.turnsBeforeBroad,
      context_at_edit: measured.contextAtEdit,
      context_first: measured.contextFirst,
      turns: measured.turns,
      brief_chars: brief.chars,
      brief_relocated: brief.relocated,
      brief_sections: attempt.brief_sections || null,
    });
  }
  rows.sort((a, b) => a.started.localeCompare(b.started));
  const groups = {};
  for (const row of rows) {
    const key = `${row.workspace} ${row.later ? "later" : "first"}${row.kind === "verify" ? " verify" : ""}`;
    (groups[key] ||= []).push(row);
  }
  const summary = Object.fromEntries(
    Object.entries(groups)
      .sort()
      .map(([key, list]) => [key, summarize(list)]),
  );
  if (opts.json) {
    console.log(JSON.stringify({ summary, rows }, null, 2));
    return;
  }
  if (opts.rows) {
    console.log(["attempt", "plan", "ws", "pos", "kind", "cand", "pre", "pre broad", "ctx@edit", "turns", "brief", "title"].join("\t"));
    for (const row of rows)
      console.log(
        [
          row.attempt,
          row.plan,
          row.workspace,
          row.later ? `later#${row.stage_index + 1}` : `first#${row.stage_index + 1}`,
          row.kind,
          row.handover_candidates,
          row.turns_before_edit ?? "-",
          row.turns_before_edit_broad ?? "-",
          row.context_at_edit ?? "-",
          row.turns,
          row.brief_chars + (row.brief_relocated ? "*" : ""),
          row.title.slice(0, 60),
        ].join("\t"),
      );
    console.log("");
  }
  const fmt = (s) => (s.n ? `${s.p25} / ${s.median} / ${s.p75}` : "-");
  console.log("group\tattempts\twith edit\tturns before 1st edit (p25/med/p75)\tsame, broad rule\tcontext at 1st edit\ttotal turns\tbrief chars");
  for (const [key, s] of Object.entries(summary))
    console.log(
      [key, s.attempts, s.with_edit, fmt(s.turns_before_edit), fmt(s.turns_before_edit_broad), fmt(s.context_at_edit), fmt(s.turns), fmt(s.brief_chars)].join("\t"),
    );
}

try {
  main();
} catch (error) {
  console.error(`measure-orientation: ${error.message}`);
  process.exit(1);
}
