import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const translations = new Map(readFileSync(new URL('../shell/i18n/zh-CN.tsv', import.meta.url), 'utf8')
  .split(/\r?\n/)
  .filter(line => line.trim() && !line.startsWith('#'))
  .map(line => line.split('\t').slice(0, 2).map(value => value
    .replace(/\\n/g, '\n').replace(/\\t/g, '\t').replace(/\\\\/g, '\\'))));

test('missing-file message keeps its path and newline in the source key', () => {
  assert.equal(translations.get('{path}\nnot found'), '{path}\n未找到');
});

test('plural summary does not acquire a file path from the following row', () => {
  assert.equal(translations.get('{n} {what}s'), '{n} {what}');
});

test('translations preserve the source formatting placeholders', () => {
  const placeholders = text => [...text.matchAll(/\{[A-Za-z_][^{}]*\}/g)]
    .map(match => match[0]).sort();
  for (const [source, translated] of translations) {
    assert.deepEqual(placeholders(translated), placeholders(source), source);
  }
});

test('the generated catalog retains every local translation and falls back to upstream zh-Hans', () => {
  const patch = readFileSync(new URL('../shell/patches/soundcraft-zh-cn.patch', import.meta.url), 'utf8');
  const additions = patch.split(/\r?\n/).filter(line => line.startsWith('+')).map(line => line.slice(1));
  const entries = new Set(additions.filter(line => line.startsWith('        "')));
  const escape = s => s.replace(/\\/g, '\\\\').replace(/"/g, '\\"')
    .replace(/[\u0000-\u001f\u007f]/g, c => `\\u{${c.codePointAt(0).toString(16)}}`);
  for (const [source, translated] of translations) {
    assert.ok(entries.has(`        "${escape(source)}" => "${escape(translated.trimEnd())}",`), source);
  }
  assert.equal(entries.size, translations.size);
  const glue = additions.filter(line => !entries.has(line)).join('\n');
  assert.match(glue, /zh_cn::translate\(source\)\.or_else\(\|\| zh_hans::translate\(source\)\)\.unwrap_or\(source\)/);
  assert.match(glue, /const Chinese: Self = Self::SimplifiedChinese;/);
  assert.match(glue, /alias = "zh-CN"/);
  assert.doesNotMatch(glue, /pub const ALL:|^\s*Chinese,$/m);
});
