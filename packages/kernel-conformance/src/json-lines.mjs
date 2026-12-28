// Reads the logs that the stubs write as JSON lines, while they may still be writing them. Plain
// JavaScript, because the scripted stub reads its own log with it and runs without a TypeScript loader.
import { existsSync, readFileSync } from 'node:fs';

/**
 * The lines of `text` that are ended by a line feed, without their line ends and without blank ones.
 * What comes after the last line feed is not written to its end yet: a line appended with a single write
 * can still be seen in part (on Linux up to a page boundary of the file). It is left out here and is a
 * line like any other for whoever reads the file again later.
 */
export function completeLines(text) {
  return text.split('\n').slice(0, -1).map(line => line.endsWith('\r') ? line.slice(0, -1) : line).filter(Boolean);
}

/** The complete lines of a log that may not be there yet. */
export function readCompleteLines(file) {
  return existsSync(file) ? completeLines(readFileSync(file, 'utf8')) : [];
}

/** The entries of a JSON lines log so far. A complete line that is no JSON is an error, never skipped. */
export function readJsonLines(file) {
  return readCompleteLines(file).map(line => JSON.parse(line));
}
