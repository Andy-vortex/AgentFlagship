// Times the steps of a CI job.
//
//   node scripts/ci-timed.mjs <label> <command> [arguments...]   runs the command, prints its seconds, exits as it did
//   node scripts/ci-timed.mjs --summary                          puts "step / seconds" on the run's summary page
//
// The times are kept in $RUNNER_TEMP/step-times.jsonl. A step is written there when it starts and again when it
// ends, so that one cut off by the job's time limit is in the table too.
import { spawn } from 'node:child_process';
import { appendFileSync, existsSync, readFileSync } from 'node:fs';
import { constants, tmpdir } from 'node:os';
import path from 'node:path';

const file = path.join(process.env.RUNNER_TEMP || tmpdir(), 'step-times.jsonl');
// Losing a time must not turn a check red.
const note = row => {
  try { appendFileSync(file, JSON.stringify(row) + '\n'); } catch (error) { console.log(`::warning::step time not kept: ${error.message}`); }
};

function summary() {
  const steps = new Map();
  if (existsSync(file)) {
    for (const row of readFileSync(file, 'utf8').trim().split('\n').map(line => JSON.parse(line))) steps.set(row.label, { ...steps.get(row.label), ...row });
  }
  const rows = [...steps.values()].map(({ label, start, seconds, code }) => seconds === undefined
    ? `| ${label} | more than ${Math.round((Date.now() - start) / 1000)} | cut off |`
    : `| ${label} | ${Math.round(seconds)} | ${code === 0 ? 'passed' : `FAILED (exit ${code})`} |`);
  const total = [...steps.values()].reduce((sum, step) => sum + (step.seconds ?? 0), 0);
  const text = [`### ${process.env.GITHUB_JOB ?? 'Steps'}`, '', '| Step | Seconds | Result |', '| --- | ---: | --- |', ...rows, `| finished steps together | ${Math.round(total)} | |`, ''].join('\n');
  console.log(text);
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, text + '\n');
}

function timed(label, command, args) {
  const start = Date.now();
  note({ label, start });
  const child = spawn(command, args, { stdio: 'inherit' });
  for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => child.kill(signal));
  const end = code => {
    const seconds = (Date.now() - start) / 1000;
    note({ label, seconds, code });
    console.log(`${label}: ${seconds.toFixed(1)} s`);
    process.exitCode = code;
  };
  child.on('error', error => { console.error(`${command}: ${error.message}`); end(127); });
  child.on('exit', (code, signal) => end(code ?? 128 + constants.signals[signal]));
}

const [label, command, ...args] = process.argv.slice(2);
if (label === '--summary' && !command) summary();
else if (label && command) timed(label, command, args);
else throw new Error('usage: node scripts/ci-timed.mjs <label> <command> [arguments...] | --summary');
