import { describe, test, expect } from 'bun:test';
import { harness } from './harness';

// Regression tests for the incremental mutation flushing in the mirror: edits
// that happen while a subtree is detached are invisible to the observer and
// must still reach the page when the subtree returns, and small updates on
// large trees must stay small instead of reserializing everything.
describe('incremental mirror synchronization', () => {
  function pageText(h: ReturnType<typeof harness>) {
    return h.page.window.document.body.textContent;
  }
  function opsSince(h: ReturnType<typeof harness>, marker: number) {
    return h.batches.slice(marker).flatMap((batch) => batch.ops);
  }

  test('text edited while detached reaches the page on reinsertion', async () => {
    const h = harness(),
      d = h.shim.document;
    try {
      const row = d.createElement('div');
      row.textContent = 'before';
      const second = d.createElement('div');
      second.textContent = 'sibling';
      d.body.append(row, second);
      await h.settle();
      expect(pageText(h)).toBe('beforesibling');
      row.remove();
      await h.settle();
      expect(pageText(h)).toBe('sibling');
      // characterData on a detached subtree produces no observer records.
      (row.firstChild as CharacterData).data = 'edited while loose';
      d.body.insertBefore(row, second);
      await h.settle();
      expect(h.errors).toEqual([]);
      expect(pageText(h)).toBe('edited while loosesibling');
      expect((h.page.window.document.body.firstChild as HTMLElement).tagName).toBe('DIV');
    } finally {
      h.close();
    }
  });

  test('children removed while detached stay removed on reinsertion', async () => {
    const h = harness(),
      d = h.shim.document;
    try {
      const row = d.createElement('div');
      const keep = d.createElement('span');
      keep.textContent = 'keep';
      const drop = d.createElement('span');
      drop.textContent = 'drop';
      row.append(keep, drop);
      d.body.append(row);
      await h.settle();
      expect(pageText(h)).toBe('keepdrop');
      row.remove();
      await h.settle();
      drop.remove();
      d.body.append(row);
      await h.settle();
      expect(h.errors).toEqual([]);
      expect(pageText(h)).toBe('keep');
    } finally {
      h.close();
    }
  });

  test('appending one row to a large list stays a small batch', async () => {
    const h = harness(),
      d = h.shim.document;
    try {
      for (let i = 0; i < 500; i++) {
        const row = d.createElement('div');
        row.textContent = `Row ${i}`;
        d.body.append(row);
      }
      await h.settle();
      const marker = h.batches.length;
      const extra = d.createElement('div');
      extra.textContent = 'extra';
      d.body.append(extra);
      await h.settle();
      const ops = opsSince(h, marker);
      expect(h.errors).toEqual([]);
      // create element + create text + insert text + insert row, and nothing
      // re-serialized for the 500 existing rows.
      expect(ops.length).toBeLessThanOrEqual(6);
      expect(ops.some((op) => op.op === 'insert')).toBe(true);
      expect(ops.filter((op) => op.op === 'create')).toHaveLength(2);
      const ids = new Set(ops.flatMap((op) => ('id' in op ? [op.id] : [])));
      expect(ids.size).toBeLessThanOrEqual(3);
      expect(pageText(h)).toBe(
        `${Array.from({ length: 500 }, (_, i) => `Row ${i}`).join('')}extra`
      );
    } finally {
      h.close();
    }
  });

  test('attribute toggles on a large tree emit only the attribute op', async () => {
    const h = harness(),
      d = h.shim.document;
    try {
      for (let i = 0; i < 500; i++) d.body.append(d.createElement('div'));
      await h.settle();
      const marker = h.batches.length;
      d.body.setAttribute('data-on', '');
      await h.settle();
      let ops = opsSince(h, marker);
      expect(ops).toEqual([expect.objectContaining({ op: 'attribute', name: 'data-on' })]);
      const second = h.batches.length;
      d.body.removeAttribute('data-on');
      await h.settle();
      ops = opsSince(h, second);
      expect(ops).toEqual([expect.objectContaining({ op: 'attribute', name: 'data-on' })]);
      expect(h.errors).toEqual([]);
    } finally {
      h.close();
    }
  });

  test('moving a row keeps node identity and order on the page', async () => {
    const h = harness(),
      d = h.shim.document;
    try {
      const rows: HTMLElement[] = [];
      for (let i = 0; i < 5; i++) {
        const row = d.createElement('div');
        row.textContent = `Row ${i}`;
        d.body.append(row);
        rows.push(row);
      }
      await h.settle();
      const before = [...h.page.window.document.body.children];
      d.body.append(rows[0]);
      await h.settle();
      expect(h.errors).toEqual([]);
      expect(pageText(h)).toBe('Row 1Row 2Row 3Row 4Row 0');
      const after = [...h.page.window.document.body.children];
      // The moved row is the same page element, not a recreation.
      expect(after[4]).toBe(before[0]);
      for (let i = 1; i < 5; i++) expect(after[i - 1]).toBe(before[i]);
    } finally {
      h.close();
    }
  });

  test('keyed reorder lands in the right order with identity preserved', async () => {
    const h = harness(),
      d = h.shim.document;
    try {
      const rows: HTMLElement[] = [];
      for (const key of ['a', 'b', 'c', 'd']) {
        const row = d.createElement('div');
        row.textContent = key;
        d.body.append(row);
        rows.push(row);
      }
      await h.settle();
      const before = [...h.page.window.document.body.children];
      // reverse the order: d c b a
      for (const row of rows) d.body.prepend(row);
      await h.settle();
      expect(h.errors).toEqual([]);
      expect(pageText(h)).toBe('dcba');
      const after = [...h.page.window.document.body.children];
      expect(after[0]).toBe(before[3]);
      expect(after[1]).toBe(before[2]);
      expect(after[2]).toBe(before[1]);
      expect(after[3]).toBe(before[0]);
    } finally {
      h.close();
    }
  });
});
