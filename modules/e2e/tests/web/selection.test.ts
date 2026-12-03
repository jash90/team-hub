// The tests picked in “Run tests”, as the filter of `e2e run` (`modules/e2e/web/selection.ts`).
import assert from "node:assert/strict";
import { test } from "node:test";

import { FILTER_MAX, filterOf, quoteWord } from "../../web/selection.ts";

const tests = [
  { id: 1, file: "tests/clients/list.e2e.ts", line: 12 },
  { id: 2, file: "tests/clients/list.e2e.ts", line: 30 },
  { id: 3, file: "tests/clients/edit.e2e.ts", line: 5 },
  { id: 4, file: "tests/auth/sign-in.e2e.ts", line: 3 },
  { id: 5, file: "tests/billing.e2e.ts", line: 4 },
  { id: 6, file: "tests/billing.e2e.ts", line: null },
];

const pick = (...ids: number[]) => filterOf(tests, new Set(ids));

test("nothing picked, or everything, runs the whole suite", () => {
  assert.deepEqual(pick(), { filter: null, error: null });
  assert.deepEqual(pick(1, 2, 3, 4, 5, 6), { filter: null, error: null });
});

test("a whole module is its folder", () => {
  assert.deepEqual(pick(1, 2, 3), { filter: "tests/clients", error: null });
});

test("a whole file is the file", () => {
  assert.deepEqual(pick(1, 2), {
    filter: "tests/clients/list.e2e.ts",
    error: null,
  });
});

test("a module that is one file right in tests/ is that file, not a folder that is not there", () => {
  assert.deepEqual(pick(5, 6), { filter: "tests/billing.e2e.ts", error: null });
});

test("a whole module with a file right in tests/ is its folder and that file", () => {
  const mixed = [...tests, { id: 7, file: "tests/clients.e2e.ts", line: 9 }];

  assert.deepEqual(filterOf(mixed, new Set([1, 2, 3, 7])), {
    filter: "tests/clients tests/clients.e2e.ts",
    error: null,
  });
});

test("one test is its file and line", () => {
  assert.deepEqual(pick(2), {
    filter: "tests/clients/list.e2e.ts:30",
    error: null,
  });
});

test("a mix keeps each at its shortest, in a steady order", () => {
  assert.deepEqual(pick(4, 1, 5), {
    filter: "tests/auth tests/billing.e2e.ts:4 tests/clients/list.e2e.ts:12",
    error: null,
  });
});

test("two tests on one line are named once", () => {
  const twins = [
    ...tests,
    { id: 7, file: "tests/clients/list.e2e.ts", line: 12 },
  ];

  assert.deepEqual(filterOf(twins, new Set([1, 7])), {
    filter: "tests/clients/list.e2e.ts:12",
    error: null,
  });
});

test("a test without a line is never taken to mean the whole suite", () => {
  assert.deepEqual(pick(6), { filter: null, error: "no-lines" });
});

test("a path with a space or a quote is quoted as the runner splits words", () => {
  assert.equal(quoteWord("tests/a b.e2e.ts:3"), "'tests/a b.e2e.ts:3'");
  assert.equal(quoteWord("tests/it's.e2e.ts"), `'tests/it'\\''s.e2e.ts'`);
  assert.equal(quoteWord("tests/clients"), "tests/clients");
  assert.deepEqual(
    filterOf(
      [
        { id: 1, file: "tests/a b/x.e2e.ts", line: 1 },
        { id: 2, file: "tests/c.e2e.ts", line: 1 },
      ],
      new Set([1]),
    ),
    { filter: "'tests/a b'", error: null },
  );
});

test("more single tests than the server keeps are refused, not cut", () => {
  const many = Array.from({ length: 80 }, (_, index) => ({
    id: index,
    file: "tests/clients/a-rather-long-file-name.e2e.ts",
    line: index + 1,
  }));
  const picked = filterOf(
    many,
    new Set(many.filter((_, index) => index % 2 === 0).map((test) => test.id)),
  );

  assert.equal(picked.error, "too-long");
  assert.ok((picked.filter ?? "").length > FILTER_MAX);
});

// Tests listed on a branch have no number: their file and title are their id.
const listed = [
  {
    id: "tests/cart/add.e2e.ts\u0000Cart > adds",
    file: "tests/cart/add.e2e.ts",
    line: 8,
  },
  {
    id: "tests/cart/add.e2e.ts\u0000Cart > removes",
    file: "tests/cart/add.e2e.ts",
    line: 20,
  },
  {
    id: "tests/cart/pay.e2e.ts\u0000Pay > by card",
    file: "tests/cart/pay.e2e.ts",
    line: 4,
  },
  {
    id: "tests/new.e2e.ts\u0000only on this branch",
    file: "tests/new.e2e.ts",
    line: null,
  },
];

test("tests listed on a branch are picked by file and title", () => {
  assert.deepEqual(
    filterOf(listed, new Set(["tests/cart/add.e2e.ts\u0000Cart > removes"])),
    { filter: "tests/cart/add.e2e.ts:20", error: null },
  );
  assert.deepEqual(
    filterOf(listed, new Set(listed.slice(0, 3).map((test) => test.id))),
    { filter: "tests/cart", error: null },
  );
});

test("a listed test without a line runs with its whole file", () => {
  assert.deepEqual(
    filterOf(listed, new Set(["tests/new.e2e.ts\u0000only on this branch"])),
    { filter: "tests/new.e2e.ts", error: null },
  );
});
