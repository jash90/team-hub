// The Polish of what a scheduled agents task says it did (`modules/agents/src/scheduled.rs`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { serverTranslator } from '../../../../web/src/i18n/server-match.ts';
import { exact, patterns } from '../../../../web/src/i18n/server.pl.ts';

const polish = serverTranslator(exact, patterns);
const CAP = "This month's spending cap for the server's agent is used up, so the runs wait in the queue.";

test('a summary with the spent cap comes out wholly in Polish', () => {
  assert.equal(
    polish.translate(`${CAP} Started 1 run: WEB-6`),
    'Miesięczny limit wydatków agenta serwera został wyczerpany, więc zlecenia czekają w kolejce. Utworzono 1 zlecenie: WEB-6',
  );
  assert.equal(
    polish.translate(`${CAP} Started 2 runs: WEB-3, WEB-4; skipped 2 with an unfinished run`),
    'Miesięczny limit wydatków agenta serwera został wyczerpany, więc zlecenia czekają w kolejce. Utworzone zlecenia (2): WEB-3, WEB-4; pominięte zadania z niezakończonym zleceniem: 2',
  );
});
