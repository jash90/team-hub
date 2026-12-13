# Zadania z opisu przez agenta AI („intake”): projekt i zlecenie implementacji

Stan kodu: origin/main = f5112f9. Nic jeszcze nie zbudowano.
Zasada modułu bez zmian: **agent proponuje, człowiek decyduje** (docs/agent-runs.md).

## Decyzje właściciela (2026-12-03)

Wszystkie decyzje D1–D8 i pytania Q1, Q2, Q4 rozstrzygnięto zgodnie z rekomendacją. Q3, Q5, Q6 i Q7
nie miały rekomendacji; ich rozstrzygnięcia są w tabeli. Plan poniżej opisuje tylko wybrane warianty.
Odrzucone są w §3a.

| | Decyzja |
|---|---|
| D1 | Run na poziomie projektu: `issue_id` opcjonalne (migracja §7), nowa trasa |
| D2 | Oba wejścia (okno „Nowe zgłoszenie” i /agents), jeden formularz `IntakeForm` |
| D3 | Stopniowo: pewny duplikat → nic nie powstaje (`report_duplicates`); częściowy → tworzy z `related`; komentarz w istniejącym później |
| D4 | W v1 bez pytań; niejasności idą do „Open questions”, człowiek poprawia drzewo |
| D5 | Jedna propozycja `create_issues` z całym drzewem, zatwierdzana naraz |
| D6 | `create_issues` nigdy nie jest objęta zaufaniem projektu |
| D7 | Tylko serwer w v1 |
| D8 | Triage dostaje wyszukiwanie, w osobnym PR |
| Q1 | Duplikaty szukane tylko w wybranym projekcie |
| Q2 | Po zatwierdzeniu run przypina się do epica (albo jedynego zgłoszenia) |
| Q3 | Bez powiadomień dla runu bez zgłoszenia: wystarczą podgląd na żywo i „Needs you”; `notify` w core bez zmian |
| Q4 | „Utwórz mimo to” = nowy run z dopiskiem „to nie duplikat X” |
| Q5 | **Formularz ma opcjonalne pole „pod epikiem”** (`parentKey`): zgłoszenia idą pod istniejący epic, bez nowego |
| Q6 | **Ewaluacja z prawdziwym modelem przed udostępnieniem zespołowi:** `intake` jest domyślnie wyłączony, dopóki ewaluacja nie przejdzie (PR 8) |
| Q7 | **Fałszywy endpoint modelu w e2e**, osobny PR (PR 7) |

Co te decyzje zmieniły w planie:
- Q5 → `parent_key` w migracji 4, w `NewRun`, w `AgentRun` i w kontekście modelu;
- Q6 → rodzaj `intake` poza domyślną listą rodzajów serwera, z bramką w PR 8;
- Q7 → nowy PR 7 z fałszywym modelem w e2e;
- Q3 → `tell_requester` po cichu pomija runy bez zgłoszenia.

---

## 0. Co w faktach 1–7 nie zgadza się z kodem (plan opiera się na kodzie)

| Fakt | Werdykt | Co jest w kodzie |
|---|---|---|
| 1. `agent_run.issue_id NOT NULL` | **Zgadza się, ale jest trudniejsze, niż wynika z opisu.** | `db.rs::migrate` wykonuje każdą migrację w transakcji z `foreign_keys = ON` (db.rs:33, :119). SQLite nie zdejmie `NOT NULL` przez `ALTER`, więc trzeba przebudować tabelę. `DROP TABLE agent_run` przy włączonych FK robi niejawne `DELETE`, które odpala `ON DELETE CASCADE`: znikają `agent_run_event`, `agent_proposal` i `agent_run_changes`. `PRAGMA foreign_keys` wewnątrz transakcji nic nie robi. W repo nie ma precedensu przebudowy tabeli. Rozwiązanie jest w §7. |
| 1b. (nowe) | **Zgodność klientów.** | Desktop deserializuje `AgentRun.issue_key: String` bez `default` (apps/desktop/core/src/runs.rs:120) i pobiera `/runs?mine=` (api.rs:428). Jeden run z `issueKey: null` na liście psuje cały odczyt w wydanych buildach. `kind` ma typ `open_enum!` (runs.rs:12–37: nieznany tekst → `Other`), więc run `intake` przypięty już do epica i widoczny na zwykłej liście jest bezpieczny. Inne tabele niż trzy tabele modułu nie odwołują się do `agent_run` (grep `REFERENCES agent_run`); nie ma też triggerów ani widoków. |
| 2. Agent na serwerze nic nie wyszukuje | **Zgadza się.** | `worker::context()` woła tylko `get_issue` i okrojony `get_project`, a `model::tools()` zwraca wyłącznie `propose_*`. Pętla w `carry_out` obsługuje każdy `tool_use` jako propozycję; nieznana nazwa daje błąd „There is no tool called…”. |
| 2b. (nowe) | **Run na serwerze nie umie zadać pytania.** | Worker nie ma narzędzia do pytań. `runs::answer` → `settle` → dla `on_server()` od razu `finish(Succeeded)` (runs.rs:199–212). Rozmowa z modelem żyje tylko w pamięci `carry_out`, a `take()` bierze wyłącznie runy `queued`. `carry_out` liczy `usage` od zera i nadpisuje tokeny w wierszu. Bez nowego mechanizmu wznawiania event `question`/stan `waiting` dla runu serwerowego nie istnieje (§3, D4). |
| 3. `fts_match` łączy słowa przez AND | **Zgadza się, z niuansem.** | Tekst bez operatorów (`looks_like_plain_text`, hub-core/src/query.rs:425) zamienia się w jedno wyrażenie AND z prefiksami. TQL obsługuje jednak `OR` między klauzulami: `project = WEB AND (summary ~ "login" OR text ~ "logowa")`. Wyniki **nie są sortowane po trafności**: `order_sql(&[])` daje `i.updated_at DESC`, bez bm25. Domyślny limit to 20, maksymalny 100 (builtin.rs:20–21). Tokenizer `unicode61` nie robi stemmingu, więc polska fleksja pasuje tylko przez prefiksy. |
| 4. `MAX_STEPS = 6`, 400 tys. tokenów | **Zgadza się, plus trzeci limit.** | `MAX_OUTPUT_TOKENS = 8000` na odpowiedź (model.rs:18). Odpowiedź ucięta (`max_tokens`) kończy **cały run** błędem (worker.rs:197). Całe drzewo epica musi zmieścić się w jednym wywołaniu narzędzia. Krok to jedno zapytanie do modelu; jedna odpowiedź może zawierać kilka bloków `tool_use`. |
| 5. `create_issue` istnieje, ale modelowi nie jest podawana | **Zgadza się.** | `proposal_kinds()` nie zawiera `CreateIssue` w żadnym rodzaju runu. `check()` wymaga, żeby `parent_key` już istniał. `create_subtasks` na epicu tworzy dzieci poziomu `standard` (`preview` → `issue_level == "epic"`). |
| 6. „`modules/agents` nigdzie nie wywołuje `write_creating`” | **Nieprawda.** | `proposals::decide` działa w `app.write_creating` (proposals.rs:671), tak samo narzędzie MCP `create_issue` (builtin.rs:340). Potwierdza to .claude/handoffs/jira-stage2-design.md („agents call_tool + decide + report/submit”). Zatwierdzenie `create_issue`/`create_subtasks` w projekcie z Jirą **przechodzi przez Jirę, ale tylko według lektury kodu**: tests/runs.rs nie ma żadnego testu ze źródłem kluczy. Dlatego PR 1 to test (§11). |
| 6b. (nowe) | **Kształt drzewa w Jirze.** | `JiraKeys::draft` (modules/jira/src/create.rs:125–146) pomija rodzica utworzonego w tej samej partii („becomes the parent in an edit”), ale podzadanie bez rodzica znanego Jirze odrzuca. **Nowe drzewo może więc mieć tylko poziomy epic → standard**, bez nowych podzadań pod nowymi stories. Żaden test nie sprawdza rodzica z tej samej partii. `create()` tworzy zgłoszenia w Jirze po kolei (`create_one`): błąd w połowie zostawia w Jirze to, co już powstało (`abandon` → „already created in Jira, and here with the next import”). |
| 7. Istniejące UI | **Zgadza się.** | `CreateIssueDialog` jest w core (web/src/views/create-issue.tsx). `WebModule` (web/src/modules.ts:19) **nie ma** slotu, przez który moduł dołożyłby tryb do tego okna, więc potrzebna jest mała zmiana w core (§8). `runs.tsx` ma już edytor `SubtaskEditor`, który wysyła poprawiony `payload` przez `decide`. |

---

## 1. Kształt funkcji (streszczenie)

Nowy rodzaj runu **`intake`**, uruchamiany **na poziomie projektu**, bez zgłoszenia. Wykonuje go
**tylko serwer**. Przed pierwszym zapytaniem do modelu serwer sam dobiera kandydatów na duplikaty
(ranking bm25). Model dostaje narzędzia tylko do odczytu (`find_similar_issues`, `search_issues`,
`get_issue`), działające jako zlecający. Kończy na jednej z dwóch rzeczy:
- **jedna propozycja `create_issues`**: pojedyncze zgłoszenie albo epic z dziećmi, zatwierdzana
  atomowo w `write_creating`, po wcześniejszej edycji drzewa;
- **raport duplikatów** bez propozycji, z przyciskiem „Utwórz mimo to”.

W v1 agent nie zadaje pytań. Niejasności zapisuje jako „Założenia / Otwarte pytania” w opisie,
a człowiek poprawia drzewo przed zatwierdzeniem. `create_issues` nigdy nie jest objęta zaufaniem
projektu. Po zatwierdzeniu run zostaje przypięty do utworzonego epica lub zgłoszenia.
W formularzu można wskazać istniejący epic („pod epikiem”); wtedy agent nie tworzy nowego, tylko
proponuje zgłoszenia pod nim. Funkcja jest domyślnie wyłączona, dopóki nie przejdzie ewaluacja
z prawdziwym modelem (Q6).

---

## 2. Przepływ od tekstu do zgłoszeń

```
[Okno „Nowe zgłoszenie” → zakładka „Opisz agentowi”]  albo  [/agents → „Nowe z opisu”]
   projekt (wymagany, domyślnie bieżący) + pod epikiem (opcjonalnie, Q5) + tekst (≤ 8000 znaków) + model
        │ POST /api/m/agents/projects/{key}/runs { kind: "intake", instructions, parentKey? }
        │ (409, gdy admin nie włączył intake: domyślnie wyłączony do PR 8, Q6)
        ▼
 run queued (issueKey = null, issueSummary = pierwsza linia tekstu)
        │ live: agent.run {runId, state} przez /api/stream; okno zamienia się w RunCard
        ▼
 worker.take() → carry_out:
   ctx: projekt (typy z poziomami, priorytety, etykiety, komponenty) + kandydaci
        z search::similar(tekst, projekt, 15)
   krok 1: model → 0–3 × search_issues / find_similar_issues  (równolegle, jeden krok)
   krok 2: model → 0–2 × get_issue (przycięte)                 (opcjonalnie)
   krok 3: model → propose_issues {…}  albo  report_duplicates {…}
   krok 4: model → podsumowanie
        ▼
 ┌───────────────────────────────┬────────────────────────────────┬──────────────────────────┐
 │ A. propozycja create_issues   │ B. duplikat                    │ C. tekst niezrozumiały   │
 │ run: waiting                  │ event tool "Found existing     │ brak propozycji,         │
 │ UI: edytor drzewa + podgląd   │ issues" data{duplicates[]}     │ wiadomość, czego brakuje │
 │ typów + lista „podobne”       │ run: succeeded                 │ run: succeeded           │
 │                               │ UI: karty z linkami +          │ UI: „Uzupełnij i uruchom │
 │                               │ „Utwórz mimo to”               │ ponownie” (tekst wraca   │
 │                               │ (= nowy run intake z dopiskiem │ do formularza)           │
 │                               │ „to nie duplikat X, Y”)        │                          │
 └──────────────┬────────────────┴────────────────────────────────┴──────────────────────────┘
                ▼ POST /proposals/{id}/decide { approve, note?, payload? (drzewo po edycji) }
   approve → check() jeszcze raz → apply() w write_creating:
       epic (jeśli jest) → dzieci (parent = epic) → linki „relates” → UPDATE agent_run.issue_id = epic|zgłoszenie
       Jira: próba (rollback) → Jira tworzy po kolei → druga runda pod numerami z Jiry → settle;
             rodzic z tej samej partii ustawiany edycją przez write-back
       wynik: { keys: [...], epicKey? } → run succeeded, powiadomienie „agent utworzył EPIC-12 (+5)”
   reject → proposal rejected, nic nie powstaje, run succeeded (jak dziś przez settle)
   błąd (np. Jira odrzuciła pole) → proposal failed z powodem w note, nic tutaj; w Jirze może
       zostać część („already created in Jira… WEB-41”); ponowny intake znajdzie je jako duplikat
   cancel → jak dziś: queued/waiting kończy się od razu, oczekujące propozycje są odrzucane
   pytanie → w v1 brak (serwer nie umie czekać na odpowiedź, 2b); niejasności idą do „Open questions"
       w opisie albo wariant C. Droga v2: ask_question → waiting → odpowiedź → queued z transkryptem (D4 w2)
   koniec kroków bez propozycji i bez raportu → run failed: „The agent ran out of steps before it
       proposed anything” (nie succeeded, jak dziś przy fall-through w carry_out)
```

---

## 3. Decyzje i ich szczegóły

Rozstrzygnięte 2026-12-03 (tabela na początku). Pod każdą decyzją zostają szczegóły wybranego
wariantu potrzebne do implementacji. Warianty odrzucone opisują się same; zebrane są w §3a.

### D1. Do czego przypięty jest run bez zgłoszenia: **run projektu (A)**

| | A. Run projektu (`issue_id` opcjonalne) — **rekomendacja** | B. Najpierw zgłoszenie, potem run na nim | C. Osobny mechanizm poza `agent_run` |
|---|---|---|---|
| Migracja | przebudowa `agent_run` z kopią tabel dzieci (§7), ~40 linii SQL + test | brak | nowe tabele |
| Kontrakt | `issueKey: string \| null`, nowa trasa, filtr `withoutIssue` | brak | nowy kontrakt |
| runs.rs | `SELECT` z `LEFT JOIN`, `RunRow.issue_id: Option`, `create_for_project`, `announce`/`tell_requester` z `Option`, filtr w `list`, wykluczenie w `claim` (~10 miejsc, mechanicznie) | brak | — |
| routes.rs | +1 trasa | brak | całość |
| proposals.rs | jeden helper `issue_of(row)?` w `check`/`preview`/`apply` dla 5 rodzajów, które go potrzebują (17 użyć, mechanicznie) | trzeba dodać zmianę typu task→epic w `update_fields` | — |
| runner_tools.rs | `brief`: `issueKey` może być null; claim pomija runy bez zgłoszenia (2–3 linie) | brak | — |
| panel / strona /agents | `IssuePanel` bez zmian, `DashboardPart` (panel.tsx) z zastępczym kluczem; `RunCard`: zastępczy klucz i trasa „uruchom ponownie” (~10 linii); strona: przycisk + `withoutIssue=true` | wejście w oknie tworzenia | nowy widok |
| Desktop | `issue_key: Option<String>` z `#[serde(default)]` (dla pewności, bo `/runs` domyślnie i tak nie zwraca takich runów) | brak | brak |
| Semantyka | duplikaty sprawdzane **przed** utworzeniem; odrzucenie = nic nie powstaje | zgłoszenie powstaje przed sprawdzeniem; w Jirze od razu numer, którego nie da się czysto cofnąć; odrzucenie = trzeba usuwać; szum w historii i wyszukiwarce | sprzeczne z wymaganiem „ten sam agent” |

Wariant A2 (mechanizm migracji): zmiana `db.rs::migrate`, żeby migracja oznaczona
`-- foreign_keys: off` biegła poza transakcją z wyłączonymi FK. To zmiana w core, która dotyczy
wszystkich modułów. Odradzam: kopia tabel dzieci w jednej transakcji (§7) wystarcza i jest
lokalna dla modułu.

**Dopowiedzenie do A (też do decyzji):** po zatwierdzeniu `apply` ustawia
`agent_run.issue_id` na epic albo jedyne zgłoszenie. Zysk: run widać w panelu epica jako
„jak powstało”, a kolejne powiadomienia mają do czego linkować. Koszt: `issueKey` runu zmienia się
z `null` na klucz, co nie powinno przeszkadzać, bo UI i tak dostaje to przez `agent.run`.
**Rekomenduję tak.**

### D2. Gdzie wpisuje się tekst i co widać w trakcie: **oba wejścia**

- **Wariant 1:** tylko przełącznik w `CreateIssueDialog` („Formularz | Opisz agentowi”).
- **Wariant 2:** tylko strona /agents (przycisk „Nowe z opisu”).
- **Wariant 3 (rekomendacja):** oba wejścia, jeden komponent `IntakeForm` z modułu.
  W oknie tworzenia przez nowy slot `WebModule.createModes`; na /agents jako przycisk w nagłówku.
  Uzasadnienie: okno tworzenia to miejsce, gdzie użytkownik już jest, gdy „ma coś do zrobienia”,
  a /agents to miejsce przeglądu. Komponent jest jeden, więc koszt drugiego wejścia jest mały.

W trakcie okno nie zamyka się, tylko zamienia w `RunCard` danego runu. `RunCard` już słucha
`agent.run` i pokazuje statusy „Reading…”, „Asking…”, wiadomości, zdarzenia narzędzi
(„Searched: …”) i na końcu propozycję z edytorem. Zamknięcie okna niczego nie przerywa:
run widnieje w /agents → „Needs you” i w sekcji „My work” (hook `dashboard` filtruje po
`project_id`, więc działa bez zgłoszenia). Gdy serwer nie ma klucza albo rodzaj `intake` jest
wyłączony (`AgentSettings.serverStatus`/`serverKinds`), zakładka jest nieaktywna i podaje powód.

### D3. Co agent robi, gdy znajdzie duplikat: **stopniowo (a, c; b później)**

- a) Pokazuje i nic nie tworzy.
- b) Proponuje komentarz w istniejącym zgłoszeniu. Dziś `comment` dotyczy zawsze zgłoszenia runu,
  więc trzeba by dodać `issueKey` w payloadzie dla runów bez zgłoszenia.
- c) Tworzy z powiązaniem. Propozycji linku dziś nie ma, ale `hub_app::services::issues::add_link`
  istnieje i można go wołać w `apply`.

**Rekomendacja: stopniowanie.**
- **Pewny duplikat** (istniejące zgłoszenie, otwarte albo zamknięte, pokrywa całą prośbę):
  wariant a. Model woła `report_duplicates { items: [{ key, why }] }`. Serwer sprawdza, że klucze
  istnieją i są widoczne dla zlecającego, i zapisuje event `tool` „Found existing issues”
  z `data.duplicates`. UI pokazuje karty z linkami i przycisk „Utwórz mimo to”, który uruchamia
  nowy run `intake` z dopiskiem „Osoba potwierdziła, że to nie duplikat X”.
- **Częściowe pokrycie** (temat podobny, zakres inny): wariant c. Propozycja `create_issues`
  z `related: [key]` (linki „relates to” na epicu lub zgłoszeniu) i z `possibleDuplicates`
  pokazanymi w podglądzie jako ostrzeżenie.
- **Wariant b** jako osobny, późniejszy PR, jeśli właściciel chce dopisywać nowe informacje
  do istniejącego zgłoszenia.

Uzasadnienie: właściciel chce, żeby duplikat *nie powstał*, ale fałszywy alarm nie może blokować.
Przycisk „Utwórz mimo to” kosztuje jeden run.

### D4. Kiedy agent pyta, a kiedy decyduje sam: **v1 bez pytań**

Fakt 2b: run na serwerze dziś nie umie pytać.

- **Wariant 1 (rekomendacja dla v1): bez pytań.** Agent decyduje sam, a każdą niepewność zapisuje
  jawnie: sekcja „Założenia / Otwarte pytania” w opisie epica lub zgłoszenia i zdanie w
  podsumowaniu. Kontrola człowieka przenosi się do edytora drzewa przed zatwierdzeniem.
  Gdy tekst jest za ogólny („popraw aplikację”), agent nie proponuje nic, pisze, czego brakuje,
  a UI oferuje „Uzupełnij i uruchom ponownie”.
- **Wariant 2 (v2): wznawialne runy serwerowe.**
  - Narzędzie `ask_question { text }` → event `question`, stan `waiting`; transkrypt
    (`messages`) i zużycie zapisane w nowej tabeli `agent_run_transcript(run_id, messages, input_tokens, output_tokens, cost)`.
  - `runs::answer` dla runu na serwerze z transkryptem → `state = 'queued'` (zamiast `finish`).
  - `take()` przy wznowieniu bierze transkrypt; `carry_out` startuje z zapisanym `usage`.
  - Koszt: migracja, zmiany w `worker.rs`/`runs.rs`, testy. Daje pytania także `refine`/`custom`.

Kto decyduje o czym (v1):

| Co | Kto | Uwagi |
|---|---|---|
| projekt | **człowiek** w formularzu | agent nie wybiera projektu; kandydaci domyślnie z wybranego projektu |
| epic czy zgłoszenie | agent | heurystyka w prompcie: ≥ 2 osobno sprawdzalne rezultaty albo > kilka dni pracy → epic; w edytorze jednym kliknięciem „Spłaszcz do jednego zgłoszenia” / „Zrób z tego epic” |
| typ | agent, z `issueTypes` projektu o właściwym poziomie | `check()` odrzuca nieznane typy z listą poprawnych; podgląd pokazuje domyślny typ |
| priorytet | agent, **tylko gdy tekst mówi o pilności**, inaczej domyślny | |
| etykiety / komponenty | agent, tylko istniejące w projekcie | |
| epic nadrzędny | **człowiek, opcjonalnie** w formularzu (Q5) | gdy wskazany: payload bez `epic`, `parentKey` = wskazany epic; agent czyta ten epic i jego dzieci, żeby nie zdublować istniejących zadań; człowiek może zmienić to w edytorze |
| sprint | nikt w v1: backlog | opcja na później: w formularzu „do aktywnego sprintu” (`sprint: "active"` w payloadzie) |
| osoba przypisana | nikt w v1 | |

### D5. Jedna propozycja z dziećmi czy łańcuch propozycji: **jedna, atomowa**

- **Łańcuch** (`create_issue` epica, potem `create_subtasks` na nowym kluczu): wymaga, żeby run żył
  po decyzji, czego serwer nie umie (2b). Człowiek widzi drzewo w częściach i nie zatwierdzi
  całości atomowo. Odradzam.
- **Nowa propozycja `create_issues`, zatwierdzana atomowo (rekomendacja).** Całe drzewo powstaje
  w jednej transakcji `write_creating`. W TeamHub to jest atomowe. W Jirze tylko „prawie”:
  Jira tworzy po kolei, a błąd w połowie zostawia tam część. Ryzyko opisuję w §12.

Payload (dwa poziomy, zgodnie z 6b). Projektu **nie ma** w payloadzie: zgłoszenia powstają zawsze
w projekcie runu, który wybrał człowiek. Na tym projekcie liczy się prawo edycji w `decide` i zaufanie,
więc payload nie może tego obejść. Zmiana projektu to nowy run.
```ts
type CreateIssuesPayload = {
  epic?: { summary: string; description?: string; type?: string; priority?: string; labels?: string[] };
  parentKey?: string;              // istniejący epic, pod który idą zgłoszenia (wyklucza się z `epic`); domyślnie z formularza (Q5)
  issues: { summary: string; description?: string; type?: string; priority?: string; labels?: string[]; points?: number }[];
                                   // 1..20; 0 dozwolone tylko z `epic`
  related?: string[];              // klucze do powiązania „relates to” z epicem lub jedynym zgłoszeniem
  possibleDuplicates?: { key: string; why: string }[];   // tylko do pokazania; apply ich nie dotyka
};
// result: { keys: string[]; epicKey?: string }
```

Edycja przed zatwierdzeniem: `TreeEditor` w `runs.tsx`, na wzór `SubtaskEditor`.
- Epic: włącz/wyłącz, nazwa, opis.
- Dzieci: dodaj, usuń, przestaw, edytuj nazwę/opis/typ/priorytet.
- Usunięcie „related”.

`decide` wysyła poprawiony `payload`. `check()` sprawdza go ponownie, jak dziś (proposals.rs:703).

### D6. Czy `create_issues` może być objęta zaufaniem projektu (`AgentTrust`): **nigdy**

**Rekomendacja: nie, nigdy w v1.** Dodać `AgentProposalKind::trustable()` (fałsz dla `push`,
`pull_request`, `create_issues`) i użyć go w `set_trust` zamiast samego `decided_by_runner()`.
UI ustawień projektu nie pokazuje tego rodzaju.

Uzasadnienie:
- wiele zgłoszeń naraz;
- ryzyko duplikatu;
- w Jirze efekt jest nieodwracalny;
- cała wartość funkcji to „pokaż mi, co zrobisz”.

Dziś `create_issue` i `create_subtasks` *są* dopuszczalne do zaufania. Tego nie ruszam.

### D7. Runnery (MCP `propose`) czy tylko serwer: **tylko serwer**

**Rekomendacja: tylko serwer w v1.** `AgentRunKind::Intake.server_can_run() = true` i nowy
`needs_issue() = false`.
- `runs::claim` i pierwsze pisanie przez MCP (runner `mcp-<userId>`) pomijają runy bez zgłoszenia
  (`r.issue_id IS NOT NULL`).
- MCP `propose` z `create_issues` jest odrzucany dla runu ze zgłoszeniem; propozycja należy tylko
  do runów `intake`.

Uzasadnienie: kontrakt runnera („What a runner is given”) zakłada zgłoszenie. Desktop ma
`RUNNER_KINDS = [Implement, Review, Custom]` (apps/desktop/core/src/runs.rs:64). Intake nie
potrzebuje repozytorium. v2 jest możliwe: agent kodujący ma `search_issues` w MCP natywnie.

### D8. Czy z narzędzi do odczytu skorzysta `triage`: **tak, osobny PR**

**Tak, w osobnym PR.** Triage dostaje `find_similar_issues` i `search_issues`, a prompt zmienia się
na: „zanim wskażesz duplikat, poszukaj; podaj klucz”. Osobny PR, bo fałszywy model w tests/runs.rs
(`script()`, dopasowanie do dokładnej listy narzędzi) i test jednostkowy
`each_kind_gets_only_the_proposals_that_belong_to_it` porównują pełne listy narzędzi.
`refine`/`custom` mogą dostać `get_issue` (powiązane zgłoszenia) przy okazji, ale to nie jest
potrzebne.

---

## 3a. Odrzucone warianty (dla porządku)

- D1 B „najpierw zgłoszenie”: tworzy przed sprawdzeniem duplikatów; w Jirze numer nie do cofnięcia.
  D1 C „osobny mechanizm”: sprzeczne z „ten sam agent”. D1 A2 (migracja z wyłączonymi FK w core): zbędna.
- D2: tylko okno tworzenia / tylko /agents.
- D3: sam komentarz w istniejącym zgłoszeniu jako jedyna reakcja (b zostaje na później).
- D4: wznawialne runy z pytaniami w v1 (zostają jako możliwy PR po v1).
- D5: łańcuch propozycji (wymaga runu żyjącego po decyzji).
- D6: zaufanie dla `create_issues`. D7: intake na runnerach w v1. D8: triage bez zmian.
- Q1: wszystkie widoczne projekty. Q2: run bez przypięcia. Q3: zmiana `notify` w core.
- Q4: tworzenie od razu z drzewa. Q6: ewaluacja po udostępnieniu. Q7: tylko testy ręczne.

## 4. Jak agent szuka kandydatów i jak oceniamy, że to działa

1. **Po stronie serwera, deterministycznie (rekomendacja: podstawa).** Nowa funkcja
   `hub_app::services::search::similar(app, user, project_id: Option<Id>, text, limit) -> ApiResult<Vec<IssueRow>>`:
   - `fold` + podział jak w `fts_match`;
   - odrzucenie krótkich słów (< 3 znaki) i listy stop-słów PL/EN (stała w search.rs);
   - słowa dłuższe niż 6 znaków skracane do prefiksu `max(5, len−2)` (fleksja: „logowania” → „logowa”*);
   - wyrażenie FTS5 z **OR**: `"t1"* OR "t2"* …` (najwyżej 30 słów);
   - `ORDER BY bm25(issue_fts, 0.0, 10.0, 3.0, 1.0)` (key, summary, description, comments);
   - filtr `visible_projects(user)` jak w `search()`, opcjonalnie `project_id`.

   Wyniki obejmują wszystkie statusy. Kategoria statusu jest w wierszu, żeby model wiedział,
   że coś jest „już zrobione”.
   - Worker dla `intake` woła to **przed** krokiem 1 (15 kandydatów w `first_message`). To oszczędza
     krok i daje wynik testowalny bez modelu.
   - Ta sama funkcja jako narzędzie `find_similar_issues { text, project? }`: model podaje własne
     sformułowania, np. tłumaczenie albo synonimy.
2. **Po stronie modelu:** `search_issues` (TQL). Prompt każe użyć 2–4 krótkich zapytań po słowach
   kluczowych, z `OR` i `~`, w obu językach projektu, np.
   `project = WEB AND (summary ~ "eksport" OR summary ~ "export" OR text ~ "csv")`.
   Model wysyła je równolegle w jednym kroku. `get_issue` tylko dla 1–2 najbardziej podobnych.
   Wersja dla intake jest przycięta: bez `panels`, 5 ostatnich komentarzy, opis do 4000 znaków.
3. **Bezpieczeństwo:** wyniki narzędzi to dane z trackera. Każdy `tool_result` z narzędzia do odczytu
   jest owinięty w `<tracker_data>…</tracker_data>` przez `sealed()`. Reguła w `system_prompt` zmienia
   się z „first message” na „every tool result too”. Narzędzia wołane są jako zlecający
   (`proposals::person` + `builtin::call`, jak w `context()`), więc widoczność jest taka sama jak
   jego (prywatne projekty).

**Ocena jakości** (testy z fałszywym modelem sprawdzają mechanikę, nie trafność):
- a) **Korpus w testach `similar()`** (crates/hub-app/tests/similar.rs): ~40 zgłoszeń PL/EN z odmianą,
  synonimami i zgłoszeniami zamkniętymi, plus ~20 par (tekst → oczekiwany klucz). Asercja
  **recall@5 ≥ 0.9** i „brak fałszywego kandydata na 1. miejscu dla 5 tekstów spoza korpusu”.
  To bramka dla zmian w heurystyce.
- b) **Ewaluacja z prawdziwym modelem:** test `#[ignore]` (modules/agents/tests/intake_eval.rs),
  uruchamiany ręcznie z kluczem. Ten sam korpus; mierzy trafność decyzji (duplikat / nowe /
  epic / zgłoszenie) i koszt. Wyniki w README modułu.
- c) **W produkcji:** liczba runów `intake` z `report_duplicates`, w których potem kliknięto
  „Utwórz mimo to” (fałszywe alarmy), oraz liczba propozycji odrzuconych z notatką zawierającą
  klucz innego zgłoszenia (przeoczenia). Zapytanie SQL w README. Bez nowych tabel: dane są w
  `agent_run_event.data` i `agent_proposal.note`.

---

## 5. Budżet: kroki, tokeny, długość odpowiedzi

Założenia:
- tekst ≤ 8000 znaków (~2,5 tys. tokenów);
- projekt po okrojeniu 2–6 tys.;
- wiersz wyniku wyszukiwania ~80 tokenów (`Names::row`: klucz, nazwa, status, typ, priorytet, osoba, sprint, punkty);
- przycięte `get_issue` ~1,5 tys.

Każdy krok wysyła całą rozmowę od nowa.

| Krok | Wejście (narastająco) | Wyjście |
|---|---|---|
| 1. kontekst + 15 kandydatów → 3× wyszukiwanie | ~10 tys. | ~0,3 tys. |
| 2. + 3×20 wierszy → 2× `get_issue` | ~15 tys. | ~0,1 tys. |
| 3. + 2 zgłoszenia → `propose_issues` (epic + 6 stories z opisami i kryteriami) | ~18 tys. | ~4–5 tys. |
| 4. + „Recorded as proposal” → podsumowanie | ~23 tys. | ~0,4 tys. |
| **Razem (typowo)** | **~66 tys.** | **~5–6 tys.** |

Na Sonnet 5.5 ($2/$10 za mln) to ~0,13 + 0,06 ≈ **$0,19 za run**.

Najgorsza ścieżka: odrzucona propozycja (+1 krok ~25 tys.) i przypomnienie (+1 krok) daje
**6 kroków**, ~115 tys. wejścia. Limit 400 tys. jest daleko, ale **`MAX_STEPS = 6` wyczerpuje się
dokładnie**. Do tego dochodzi `MAX_OUTPUT_TOKENS = 8000` dla drzewa z 20 dziećmi (~200 tokenów
każde, razem z opisami ~6–7 tys.), co daje mały zapas.

**Rekomendacja:**
- `model::max_steps(kind)`: `intake` → 8, reszta 6;
- `model::max_output_tokens(kind)`: `intake` → 16 000, reszta 8 000;
- limit dzieci w `create_issues`: 20;
- prompt: „opis dziecka najwyżej ~1200 znaków”.

Jeśli kandydaci z serwera wystarczą, model może zaproponować już w kroku 1, czyli w 2 krokach.

---

## 6. Zmiany kontraktu (docs/agent-runs.md, types.rs → web/src/bindings przez `cargo test`)

- `RunKind`: `| 'intake'  // turn a description into issues of a project → create_issues proposal; the server only`.
- `AgentRun.issueKey: string | null`: null dla runu projektu, dopóki nie przypięto go do utworzonego zgłoszenia.
  `issueSummary`: dla takiego runu pierwsza linia tekstu.
- `ProposalKind`: `| 'create_issues'`. Wiersz w tabeli payloadów (§3 D5), wynik `{ keys, epicKey? }`,
  zdanie „nigdy nie jest objęta zaufaniem; tylko w runach bez zgłoszenia”.
- Dla ludzi: `POST /projects/{key}/runs { kind: 'intake', instructions, model?, parentKey? }` → `AgentRun`
  (wymaga prawa edycji projektu; inne rodzaje → 400; `parentKey` musi być epikiem tego projektu → inaczej 400).
  `POST /issues/{key}/runs` z `intake` → 400. Gdy serwer nie ma `intake` na liście rodzajów → 409 z powodem.
- `AgentRun.parentKey: string | null`: epic wskazany w formularzu (Q5); „uruchom ponownie” przekazuje go dalej.
- `GET /runs?…&withoutIssue=true`: runy bez zgłoszenia pojawiają się **tylko** z tym parametrem,
  żeby starsi klienci, którzy wymagają zgłoszenia, nie dostali `null`.
- Live: `agent.run` z `issue` null i `key` null.
- Event `tool` „Found existing issues” z `data: { duplicates: [{ key, summary, status, why }] }`.
- „What a runner is given”: runy bez zgłoszenia nie są oferowane runnerom.
- README modułu: limity per rodzaj (8 kroków / 16 000 tokenów dla `intake`), narzędzia do odczytu
  w pętli serwera, `similar()`.

types.rs:
- `AgentRunKind::Intake => "intake"`, `server_can_run` += `Intake`, nowy `needs_issue()`;
- `AgentProposalKind::CreateIssues => "create_issues"`, nowy `trustable()`;
- `AgentRun.issue_key: Option<String>`, `AgentRun.parent_key: Option<String>`;
- `AgentProposalPreview.child_type: Option<String>` (typ dzieci; `issue_type` = typ epica lub zgłoszenia).

Regenerują się: `AgentRun.ts`, `AgentRunKind.ts`, `AgentProposalKind.ts`, `AgentProposalPreview.ts`.

---

## 7. Migracja (modules/agents/src/schema.rs, czwarty wpis `MIGRATIONS`)

Jedna transakcja, z FK włączonymi. Dzieci są kopiowane na bok, bo `DROP TABLE agent_run` skasuje je kaskadowo:

```sql
-- A run may belong to a project without an issue yet (kind 'intake'). SQLite cannot drop NOT
-- NULL in place, and dropping the table deletes its children through ON DELETE CASCADE, so
-- they are set aside and put back.
CREATE TABLE agent_run_event_kept AS SELECT * FROM agent_run_event;
CREATE TABLE agent_proposal_kept AS SELECT * FROM agent_proposal;
CREATE TABLE agent_run_changes_kept AS SELECT * FROM agent_run_changes;

CREATE TABLE agent_run_next (
    id INTEGER PRIMARY KEY,
    issue_id INTEGER REFERENCES issue (id) ON DELETE CASCADE,          -- NULL: a project's run
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    … wszystkie pozostałe kolumny w obecnej kolejności, łącznie z on_runner, on_runner_name …,
    parent_key TEXT                                                     -- Q5: the epic chosen in the form
);
INSERT INTO agent_run_next (<jawna lista kolumn bez parent_key>) SELECT <ta sama lista> FROM agent_run;
DROP TABLE agent_run;
ALTER TABLE agent_run_next RENAME TO agent_run;
CREATE INDEX agent_run_by_issue ON agent_run (issue_id);
CREATE INDEX agent_run_by_state ON agent_run (state, id);
CREATE INDEX agent_run_by_project ON agent_run (project_id, id);

INSERT INTO agent_run_event SELECT * FROM agent_run_event_kept;
INSERT INTO agent_proposal SELECT * FROM agent_proposal_kept;
INSERT INTO agent_run_changes SELECT * FROM agent_run_changes_kept;
DROP TABLE agent_run_event_kept; DROP TABLE agent_proposal_kept; DROP TABLE agent_run_changes_kept;
```

Do sprawdzenia testem, a nie tylko w dokumentacji SQLite:
- FK dzieci odwołują się po nazwie `agent_run`, więc po `RENAME` wskazują nową tabelę.
  Przy `legacy_alter_table = OFF` RENAME przepisuje odwołania do `agent_run_next`, a takich nie ma.
- `SELECT *` u dzieci zachowuje kolejność kolumn.

**Test migracji** (modules/agents/tests/migration.rs): baza z `migrate("agents", &MIGRATIONS[..3])`,
po jednym wierszu w każdej tabeli, potem `migrate("agents", MIGRATIONS)`.
Asercje:
- wiersze dzieci są nietknięte;
- `PRAGMA foreign_key_check` jest pusty;
- da się wstawić run z `issue_id NULL`;
- usunięcie zgłoszenia nadal kasuje jego runy.

Przestrzeń nazw migracji sprawdzić w `lib.rs:69` (wołane przez core z id modułu).

---

## 8. Zmiany po plikach i symbolach

**modules/agents/src/runs.rs**
- `SELECT`: `LEFT JOIN issue i`, `coalesce(i.summary, '')`; `RunRow.issue_id: Option<Id>`; `map_row`;
  `AgentRun.issue_key = i.key` (może być `None`), `issue_summary` = summary albo pierwsza linia `instructions`.
- `create_for_project(tx, user, project_key, &NewRun)`: tylko `kind.needs_issue() == false`,
  `project_access(...)?.require_edit()`, limit tekstu jak `MAX_INSTRUCTIONS`;
  rodzaj musi być na liście `settings::server_kinds` (inaczej 409 „The server does not take this kind of run”);
  `NewRun.parent_key` (Q5): epic tego projektu (`issue_level == "epic"`), zapisany w `agent_run.parent_key`.
  `create` odrzuca rodzaje, które nie potrzebują zgłoszenia.
- `announce`: `tx.emit("agent.run", Some(project_id), row.issue_id, …)` (już przyjmuje `Option`).
- `tell_requester`: bez zgłoszenia nie wysyła powiadomienia. `hub_app::services::notifications::notify`
  wymaga `issue_id: Id`, choć kolumna jest nullable; zgodnie z Q3 core zostaje bez zmian.
  Po przypięciu runu do epica powiadomienia działają normalnie.
- `list`/`RunFilter`: `without_issue: bool`; domyślnie `r.issue_id IS NOT NULL`.
- `claim`: warunek `r.issue_id IS NOT NULL`. `known()`: tytuł i `href` z zastępczym tekstem albo
  `/agents` dla runu bez zgłoszenia.
- `requeue_*`: bez zmian.

**modules/agents/src/routes.rs**
- `.route("/projects/{key}/runs", post(start_project_run))` → `runs::create_for_project`.
- `list_runs` przekazuje `withoutIssue`.

**modules/agents/src/worker.rs**
- `context()`: dla `intake` zamiast `get_issue` daje `{ project, candidates: search::similar(...) }`,
  a przy `parent_key` także `parentEpic: get_issue(parent_key)` (przycięte; jego lista `subtasks` to dzieci epica,
  które model porównuje z tekstem). Prompt dostaje zdanie: „The requester chose the epic …: put the issues under it
  with parentKey and propose no new epic.”
- `carry_out`: `MAX_STEPS` → `model::max_steps(kind)`.
- Pętla bloków `tool_use`, nowa gałąź **przed** propozycjami:
  `model::read_tool(name)` → `builtin::call(app, &requester, name, input)` albo `find_similar_issues`/`get_issue` (przycięte).
  Wynik trafia do `tool_result` jako `sealed(...)` w `<tracker_data>`, event `Tool` „Searched: {query} ({n} found)” / „Read {key}”.
- `report_duplicates`: walidacja kluczy jako zlecający, event `Tool` z `data.duplicates`, wynik dla modelu „Recorded”.
- `must_propose(Intake) = false`, brak przypomnienia (wariant C „za ogólne” to poprawny koniec bez propozycji).
- Wyczerpanie kroków: dziś pętla `for step in 1..=MAX_STEPS` po prostu się kończy i run jest
  `succeeded` z „The model gave no summary.”. Dla `intake` (i każdego rodzaju z narzędziami do odczytu)
  ostatni krok wysyłamy tylko z narzędziami `propose_issues`/`report_duplicates` (bez narzędzi do odczytu)
  i z `tool_choice: { type: "any" }`. Jeśli mimo to nic nie przyszło: `ApiError::conflict("The agent ran out of steps
  before it proposed anything")` → run `failed`.

**modules/agents/src/model.rs**
- `task(Intake)`: §9.
- `proposal_kinds(Intake) = [CreateIssues]`; `CreateIssues` nie trafia do `_` (custom).
- `read_tools(kind)`:
  - `Intake` → `find_similar_issues`, `search_issues`, `get_issue`, `report_duplicates`;
  - `Triage` → `find_similar_issues`, `search_issues` (PR D8);
  - reszta → `[]`.
- `tools(kind)` = `read_tools` + propozycje.
- `tool(CreateIssues)`: schemat payloadu §3 D5, `propose_issues`.
- `max_steps(kind)`, `max_output_tokens(kind)`; `request(...)` przyjmuje `max_tokens`.
- `system_prompt`: reguła o `<tracker_data>` obejmuje też wyniki narzędzi; zdanie „read tools only read; propose tools only propose”.
- `first_message`: dla `intake` blok danych to `{ project, candidates }`, a tekst zlecającego
  w `<requester_instructions>` (jak dziś).

**modules/agents/src/proposals.rs**
- `CreateIssuesPayload` (+ struktury `NewEpic`, `NewChild`), `MAX_NEW_ISSUES = 20`.
- `check(CreateIssues)`:
  - run bez zgłoszenia; projekt = `row.project_id` (payload nie ma `projectKey`);
  - `project_access_by_id(requester, row.project_id).require_edit()`;
  - `epic` XOR `parentKey`;
  - `parentKey` musi być epikiem tego projektu;
  - typy: epic → poziom `epic`, dzieci → `standard` (`names::type_id` + sprawdzenie poziomu);
  - priorytety przez `names::priority`; etykiety oczyszczone;
  - `related`/`possibleDuplicates`: klucze istnieją i są widoczne;
  - 1–20 dzieci (0 tylko z epikiem); nazwy niepuste.
- `preview(CreateIssues)`: `issue_type` (epic albo pierwsze zgłoszenie, przez `default_type`),
  `child_type`; nic nie zależy od `row.issue_id`.
- `apply(CreateIssues)`:
  - `create_issue` epica (`type_id` epic);
  - potem dzieci z `parent_key = epic`, bez sprintu;
  - `hub_app::services::issues::add_link(tx, approver, top, LinkType::Relates, key)` dla `related`;
  - `UPDATE agent_run SET issue_id = top WHERE id = run` (D1);
  - wynik `{ keys, epicKey }`.

  Wszystko wewnątrz istniejącego `decide` → `write_creating`. Kolejność epic → dzieci jest istotna
  dla Jiry: draft dziecka widzi rodzica z tym samym `created_at`.
- Helper `issue_of(row) -> ApiResult<Id>` (400 „This kind of proposal needs an issue”) w gałęziach
  `Comment`, `Transition`, `UpdateFields`, `CreateSubtasks`, `LogWork` w `check`/`preview`/`apply`.
- `set_trust`: filtr `kind.trustable()`; `submit`: `trusted` także przez `trustable()`. `kind_words(CreateIssues) = "new issues"`.

**modules/agents/src/runner_tools.rs**: `brief` → `"issueKey": run.issue_key` (może być null).
Pierwsze pisanie przez MCP (`mine()`) nie przejmuje runu bez zgłoszenia. Spec `propose` (runner_tools.rs:55)
wylicza w opisie i w `enum` stałą listę rodzajów; **nie** dopisujemy tam `create_issues`, bo runnery go
nie używają. Serwer i tak odrzuca go w `proposals::add` dla runu ze zgłoszeniem.

**modules/agents/src/settings.rs** (Q6): `server_kinds()` bez zapisanej listy zwraca dziś wszystkie
rodzaje z `server_can_run()`. Dodać `AgentRunKind::on_by_default()` (fałsz dla `Intake`) i użyć go
w gałęzi `None`. Dzięki temu po wdrożeniu `intake` jest wyłączony wszędzie, dopóki admin go nie włączy.
PR 8 (po ewaluacji) przestawia `on_by_default(Intake)` na prawdę. Instalacje z zapisaną listą i tak
wymagają włączenia przez admina, więc UI musi to jasno powiedzieć (D2).

**modules/agents/src/scheduled.rs**: `runs::create(...)?.issue_key` → `Option`; zadania cykliczne
zawsze są na zgłoszeniach, więc wystarczy `.unwrap_or_default()` albo zwracanie klucza z `create`.

**modules/agents/src/lib.rs**: `decorate_issues`/`issue_panel` bez zmian (filtrują po `issue_id`);
`dashboard` działa przez `LEFT JOIN`.

**crates/hub-app/src/services/search.rs**: `similar()` + stop-słowa. Eksport w `services::search`.

**Web**
- web/src/modules.ts: slot `createModes?: { id: string; label: () => string; render: (props: { projectKey: string | null; onClose: () => void }) => ReactNode }[]`.
- web/src/views/create-issue.tsx: przełącznik trybu nad formularzem, gdy jakiś moduł daje `createModes`.
- modules/agents/web/intake.tsx (nowy):
  - `IntakeForm`: projekt (Picker), opcjonalnie „pod epikiem” (Picker otwartych epików projektu,
    jak `loadEpics` w create-issue.tsx; Q5), textarea, model, „Zleć”;
  - po starcie renderuje `RunCard` z `open`;
  - „Uzupełnij i uruchom ponownie” / „Utwórz mimo to” wypełniają formularz.
- modules/agents/web/index.tsx: `createModes: [{ id: 'agents', label: () => t('Describe it for the agent'), render: … }]`.
- modules/agents/web/page.tsx:
  - przycisk „Nowe z opisu” w `view-head` (otwiera `Dialog` z `IntakeForm`);
  - `useRuns(… + '&withoutIssue=true')`;
  - pusty stan wspomina nowe wejście.
- modules/agents/web/runs.tsx:
  - `RunCard`: `run.issueKey ?? t('New from description')`;
  - „uruchom ponownie” dla `intake` → `/projects/${run.projectKey}/runs`;
  - `ProposalPreview`/`ProposalCard` dla `create_issues`: `TreeEditor` i ostrzeżenie „possible duplicates”;
  - `proposalLabel` + `create_issues`; `PROPOSAL_WORDS` + `'new issues': 'create_issues'` (tłumaczenie statusów z `kind_words`);
  - `Stream`: zdarzenie z `data.duplicates` jako karty z linkami (`IssueKey`) + „Utwórz mimo to”;
  - `kindLabel` + `intake`.
- modules/agents/web/settings.tsx: `ProjectTrust` nie pokazuje `create_issues`;
  `AgentsSettings` pokazuje `intake` na liście rodzajów serwera.
- modules/agents/web/pl.ts: polskie teksty.

**Desktop**: apps/desktop/core/src/runs.rs:120 → `#[serde(default)] pub issue_key: Option<String>`
i dopasowanie miejsc, które go czytają (ui: `thread.tsx`, `inspector.tsx`, `bits.tsx`, `proposals.tsx`).
Przy filtrze `withoutIssue` to tylko zabezpieczenie, więc może pójść w osobnym PR desktopu.

---

## 9. Prompt zadania (styl `task()` w model.rs)

```rust
AgentRunKind::Intake => {
    "Turn the requester's description into issues of the project in the tracker data. First find out whether the work is \
     already there: the candidates listed with the data were found by the words of the description; look further with \
     find_similar_issues (your own phrasing, also in the project's other language) and with two to four short keyword \
     searches in search_issues, such as project = KEY AND (summary ~ \"export\" OR text ~ \"csv\"), all in one turn. Read a \
     candidate with get_issue only when its summary is not enough to judge. If existing issues, open or done, already \
     cover the whole request, propose nothing: call report_duplicates with each one and why, and say so in your summary. \
     Otherwise decide the shape: one issue when it is a single piece of work someone can finish in a few days; an epic \
     with issues under it when it holds several results that can be done and checked separately. Give each issue a \
     summary that names the outcome and a description that says what is wanted and why, with acceptance criteria as a \
     Markdown checklist, under about 1200 characters. Keep every fact of the description and invent no requirements: \
     put assumptions and open questions in the epic's (or the issue's) description under \"Open questions\". Use the \
     project's issue types, labels and priorities; set a priority only when the description says how urgent it is; \
     assign nobody and no sprint. Name issues that are related but not the same in related, and partial overlaps in \
     possibleDuplicates with why. Propose everything in one call of propose_issues. If the description is too vague to \
     act on, propose nothing and say what is missing."
}
```

Opisy nowych narzędzi (w `model::tool` / `read_tool`):
- `find_similar_issues { text, limit? }`: „Issues whose words are closest to this text, best first. Read-only.”
- `search_issues { query, limit? }`: opis z builtin.rs + „Plain words are all required; use OR between `~` clauses for alternatives. Read-only.”
- `get_issue { key }`: „Read one issue (description, last comments, links, subtasks). Read-only.”
- `report_duplicates { items: [{ key, why }] }`: „Say which existing issues already cover the request. Nothing is changed.”
- `propose_issues`: schemat z D5. „A person can edit the tree and decides whether the issues are created, all at once.”

---

## 10. Testy

**modules/agents/tests/runs.rs** (fałszywy model na 127.0.0.1):
- `script()`:
  - lista `tools` filtrowana do narzędzi `propose_*` (narzędzia do odczytu nie psują dopasowań);
  - nowe gałęzie dla `["propose_issues"]` sterowane znacznikami w tekście (`[duplicate]`, `[single]`, `[epic]`, `[vague]`, `[search]`);
  - etap rozpoznawany po liczbie `tool_result` w ostatniej wiadomości.
- `world()`: opcjonalny dodatkowy moduł; nowy moduł testowy `FakeKeys` (`Module` + `KeySource`
  dla projektu `JIR`, wzór z crates/hub-app/tests/key_source.rs: kolejne numery, zapis draftów).

Testy:
1. `intake_proposes_an_epic_with_its_issues_and_one_approval_creates_them_all_under_it`:
   - poziomy i rodzic;
   - brak sprintu;
   - etykieta „AI agent” w historii;
   - `result.keys`;
   - run przypięty do epica (`issueKey`);
   - panel epica pokazuje run;
   - run `succeeded`.
2. `intake_for_a_single_piece_of_work_proposes_one_issue`.
3. `intake_that_finds_a_duplicate_proposes_nothing_and_names_it`:
   - w 2. zapytaniu do modelu jest `tool_result` z kluczem istniejącego zgłoszenia, wewnątrz `<tracker_data>`;
   - event z `data.duplicates`;
   - zero propozycji;
   - run `succeeded`.
4. `the_candidates_and_searches_are_the_requesters_own`: zgłoszenie z prywatnego projektu,
   którego zlecający nie widzi, nie trafia ani do kandydatów, ani do wyników `search_issues`.
5. `tracker_text_in_a_search_result_cannot_close_its_block`: opis z `</tracker_data>` w wyniku narzędzia.
6. `an_edited_tree_is_checked_again_and_a_rejected_one_creates_nothing`:
   - usunięte dziecko;
   - zły typ → 400 z listą typów;
   - `reject` → brak zgłoszeń.
7. `new_issues_are_never_applied_on_trust`: `PUT trust` z `create_issues` zapisuje się bez niego;
   `submit` nie stosuje propozycji od razu.
8. `in_a_project_whose_keys_another_system_gives_approving_creates_through_it`:
   - `FakeKeys` dostaje drafty w kolejności epic → dzieci;
   - numery z „systemu”;
   - dzieci mają rodzica;
   - odmowa `FakeKeys` → propozycja `failed` z powodem, nic tutaj;
   - ten sam test dla dzisiejszych `create_subtasks` i `create_issue` (PR 1).
9. `runners_cannot_take_a_project_run_and_create_issues_belongs_to_intake_only`: `claim`, pierwsze
   pisanie przez MCP, `propose create_issues` na runie ze zgłoszeniem → 400.
10. `runs_without_an_issue_are_listed_only_when_asked_for`: `/runs` bez i z `withoutIssue=true`.
11. `intake_that_searches_three_times_still_ends_within_its_steps`: liczba zapytań do fałszywego modelu ≤ `max_steps(Intake)`.
12. `starting_intake_needs_edit_access_to_the_project`.
13. `intake_under_a_chosen_epic_proposes_issues_under_it_and_sees_its_children` (Q5):
    - w pierwszym zapytaniu do modelu jest `parentEpic` z jego dziećmi;
    - propozycja bez `epic`, z `parentKey`; po zatwierdzeniu dzieci są pod tym epikiem;
    - `parentKey`, który nie jest epikiem albo jest z innego projektu → 400.
14. `intake_is_off_until_an_administrator_turns_it_on` (Q6): bez zapisanej listy rodzajów trasa
    odpowiada 409; po włączeniu w ustawieniach run startuje.

**e2e/ (PR 7, Q7)**:
- `e2e/support/fake-model.ts`: serwer HTTP na 127.0.0.1 z `POST /v1/messages`, skrypt odpowiedzi
  jak `script()` w tests/runs.rs (kandydaci → `propose_issues` z epikiem i 3 zadaniami; znacznik
  `[duplicate]` → `report_duplicates`).
- Przygotowanie: admin ustawia `apiUrl` na fałszywy serwer, klucz testowy i `serverKinds` z `intake`
  (`PUT /api/m/agents/settings`; `clean_api_url` przyjmuje `http://127.0.0.1`, jak w testach Rust).
- `e2e/tests/intake.e2e.ts`:
  - okno „Nowe zgłoszenie” → „Opisz agentowi” → tekst → widać przebieg na żywo → edycja drzewa
    (usunięcie zadania) → „Zatwierdź” → zgłoszenia na liście, epic z 2 zadaniami;
  - ścieżka duplikatu: karty z linkami, „Utwórz mimo to” uzupełnia formularz;
  - /agents → „Nowe z opisu” otwiera ten sam formularz.
- Do sprawdzenia przy PR: jak e2e uruchamia serwer (e2e.config.ts) i czy worker agentów działa
  w tym trybie.

**modules/agents/src/model.rs (unit)**: listy narzędzi dla `Intake`/`Triage`;
`request` ustawia `max_tokens` per rodzaj.

**modules/agents/tests/migration.rs**: §7.

**crates/hub-app/tests/similar.rs**: korpus i recall@5 (§4a); prywatne projekty; puste/krótkie teksty.

**modules/jira/tests/write_back.rs**:
- `an_epic_and_its_issues_made_together_get_their_parent_in_jira`: jeden `write_creating`
  z epikiem i dzieckiem; po rundzie write-back dziecko ma `parent` w fałszywej Jirze;
- wariant z podzadaniem pod nowym storym → konflikt z komunikatem.

**E2E** (opcjonalnie, e2e/): wpisanie tekstu w oknie tworzenia → propozycja → edycja → zatwierdzenie.
Wymaga fałszywego modelu w środowisku e2e; sprawdzić, czy jest. Jeśli nie, poza zakresem.

---

## 11. Podział na PR-y (każdy do zmergowania osobno)

1. **Test: propozycje tworzące w projekcie ze źródłem kluczy.** `FakeKeys` w tests/runs.rs;
   `create_subtasks` i `create_issue` przez `decide` i przez zaufanie; test Jiry „epic + dziecko
   w jednej partii”. Bez zmian produkcyjnych, chyba że test pokaże błąd. Rozstrzyga fakt 6 testem.
2. **`search::similar()` + korpus** (crates/hub-app). Samodzielne, nic jeszcze tego nie woła.
3. **Narzędzia do odczytu w pętli serwera** (worker.rs, model.rs):
   - `read_tools(kind)`, `sealed` wyniki, `max_steps`/`max_output_tokens` per rodzaj;
   - **triage** dostaje `find_similar_issues`/`search_issues` z nowym promptem (D8);
   - testy triage z wyszukiwaniem; poprawka `script()`.
4. **Runy bez zgłoszenia:**
   - migracja 4 + test migracji;
   - `AgentRunKind::Intake` dodany do enum, ale `POST /projects/{key}/runs` odpowiada 409 „not available yet”,
     dopóki nie wejdzie PR 5. Dzięki temu nikt nie dostanie pustego runu, a `server_kinds` bez zapisanej
     listy nie włączy połowicznej funkcji;
   - `POST /projects/{key}/runs`, `withoutIssue`, wykluczenie w `claim`/MCP, `issue_of()` w proposals.rs;
   - kontrakt (§6 bez `create_issues`);
   - web: `RunCard` z zastępczym kluczem, /agents z `withoutIssue=true`;
   - desktop: `Option<String>` (może iść równolegle w PR desktopu).
5. **`create_issues` + prompt intake + `report_duplicates`:**
   - proposals.rs (`check`/`preview`/`apply`, `trustable()`), model.rs, worker.rs (`context` z kandydatami);
   - kontrakt (reszta §6), w tym `parentKey` w trasie i w `AgentRun` (Q5);
   - `on_by_default(Intake) = false` w settings.rs (Q6);
   - testy 1–3, 5–9, 11, 13, 14.

   Od tego PR funkcja działa przez API (trasa przestaje odpowiadać 409).
6. **UI:** slot `createModes` + `IntakeForm` w oknie tworzenia i na /agents, `TreeEditor`, karty
   duplikatów, „Utwórz mimo to”, ustawienia (trust, rodzaje serwera), pl.ts.
   Q5: pole „pod epikiem” w `IntakeForm`.
7. **e2e z fałszywym modelem** (Q7): `e2e/support/fake-model.ts` + `e2e/tests/intake.e2e.ts` (§10).
8. **Ewaluacja z prawdziwym modelem i włączenie** (Q6):
   - `modules/agents/tests/intake_eval.rs` (`#[ignore]`, z kluczem): korpus z §4a, trafność decyzji
     (duplikat / nowe / epic / pojedyncze zgłoszenie) i koszt;
   - progi do przejścia, do ustalenia przed PR: np. ≥ 90% duplikatów wykrytych, ≤ 1 fałszywy alarm na 10
     nowych tekstów, ≥ 80% zgodności kształtu (epic czy zgłoszenie);
   - wynik w README modułu;
   - dopiero po przejściu `on_by_default(Intake) = true` i udostępnienie zespołowi.
9. *Po v1 (poza zakresem, zapisane na później)*:
   - pytania na serwerze (wznawialne runy, D4 w2);
   - komentarz do istniejącego zgłoszenia (D3 b);
   - „do aktywnego sprintu”;
   - intake na runnerach (D7).

---

## 12. Ryzyka

- **Migracja kasująca historię runów.** Przy błędzie w SQL z §7 kaskada zabiera zdarzenia,
  propozycje i zmiany. Ochrona: test migracji na wypełnionej bazie i kopia pliku bazy przed
  wdrożeniem (do sprawdzenia, czy deploy robi backup).
- **Jira nie jest atomowa.** `create()` tworzy po kolei; błąd przy 4. z 7 zostawia 3 w Jirze
  (wrócą z najbliższym importem), a propozycja jest `failed` i nie da się jej powtórzyć.
  Łagodzenie:
  - komunikat już podaje klucze;
  - ponowny intake znajdzie je jako duplikaty;
  - kiedyś „Ponów brakujące” (nowa propozycja z pozostałymi dziećmi i `parentKey`).
- **Jira i typy.** Typ epica lub zgłoszenia musi mieć odpowiednik w Jirze. Podgląd tego nie
  pokazuje, a błąd wychodzi dopiero przy zatwierdzeniu. Rodzic z tej samej partii jest ustawiany
  edycją przez write-back, czyli przez chwilę dziecko w Jirze nie ma epica.
- **Jakość wykrywania duplikatów.** FTS bez stemmingu, PL/EN; fałszywe alarmy blokują
  („Utwórz mimo to” to łagodzi), przeoczenia tworzą duplikaty. Bramka: korpus §4a; metryki §4c.
- **Prompt injection przez wyniki wyszukiwania.** Cudze opisy trafiają do modelu.
  `sealed` + reguła w system prompcie + to, że model nic nie zmienia bez człowieka.
- **Limity.** Drzewo > 20 dzieci albo długie opisy → ucięta odpowiedź → run `failed`.
  Łagodzenie: limit dzieci, wskazówka długości, `max_output_tokens(intake) = 16 000`.
- **Zgodność klientów.** Stary desktop i null w `issueKey`; zabezpieczone filtrem `withoutIssue`.
  Do sprawdzenia też integracje czytające `/runs` (w repo nie znalazłem innych).
- **Koszt.** ~$0,2 za run na Sonnecie. „Utwórz mimo to” i „Uzupełnij” to kolejne runy.
  Miesięczny limit (`monthly_cap_usd`) obejmuje je automatycznie.
- **Włączenie rodzaju.** `intake` jest wyłączony wszędzie do PR 8 (Q6), a na instalacjach z zapisaną
  listą rodzajów serwera także po nim, dopóki admin go nie włączy. UI musi to jasno powiedzieć (D2).
- **Ewaluacja jako bramka.** Progi PR 8 trzeba ustalić przed jej uruchomieniem, żeby wynik nie był
  dopasowany do progów po fakcie. Korpus jest mały (~40 zgłoszeń), więc wynik jest orientacyjny.

## 13. Otwarte pytania

Q1–Q7 rozstrzygnięte (tabela na początku). Zostają drobiazgi do ustalenia przy implementacji:
- progi ewaluacji w PR 8 (propozycja w §11);
- czy pole „pod epikiem” pokazuje tylko otwarte epiki (propozycja: tak, jak `loadEpics(…, { open: true })`);
- jak e2e uruchamia serwer i czy worker agentów działa w tym trybie (sprawdzić w PR 7).

---

## Stan wykonania (aktualizowany na granicach PR)

Plan wykonania PR 1–5 (delta do tego dokumentu, poprawki zweryfikowane w kodzie):
`~/.claude/plans/claude-handoffs-ai-issue-intak-shimmering-hearth-of-b54efa0e-524e-4674-8e1a-11a5e4c5b90c.md`.
Tryb: po kolei, **merguje użytkownik**; bez kopii bazy przed PR 4 (decyzja użytkownika).

- **PR 1 → #16** (`test/agents-key-source`): fakt 6 potwierdzony testem, bez zmian produkcyjnych.
  `world_with` + `FakeKeys` (projekt `JIR`) w modules/agents/tests/runs.rs; testy Jiry: epic + story
  w jednej partii (rodzic dochodzi edycją write-back), podzadanie z rodzicem w tej samej partii → odmowa.
- **PR 2 → #17** (`feat/search-similar`). Odstępstwa od §4:
  - `similar(connection, user, project_id, text, limit)` przyjmuje `&Connection` (nie `App`);
  - `SimilarIssue { key, summary, issueType, status, category }` jest w hub-app search.rs, nie w hub-core;
  - rdzeń = `max(5, ceil(0.6·len))` dla słów > 6 liter (zamiast `len−2`: „eksportować” → `eksport*`);
  - MATCH tylko w `{summary description comments}`: klucz projektu pasowałby do każdego zgłoszenia;
  - recall@5 = 1.0 (bez rdzeni 0.81, bramka ≥ 0.9 to łapie).
- PR 1 i PR 2 zmergowane (squash). Użytkownik: „jak jest approve od pullfroga merguj” → merguję sam.
- **PR 3 → #18** (`feat/agents-read-tools`): `model::read_tools/max_steps/max_output_tokens/timeout`,
  `tools(kind, last_step)`, `tracker_data()`; `worker::read_tracker` (jako zlecający, `similar` bez
  własnego zgłoszenia). Timeout nie jest ponawiany; urwane body tylko przy statusie do ponowienia.
  Bez `tool_choice` (dojdzie w PR 5 dla intake). Uwaga na PR 5: w ostatnim kroku `tools` nie może być
  puste, jeśli historia ma tool_use (API odrzuca).
- PR 3 zmergowany.
- **PR 4 → #19** (`feat/agents-project-runs`): migracja 4 + `tests/migration.rs`; `Intake`,
  `needs_issue()`; `RunRow.issue_id: Option` z `issue()`/`key()`; `create_for_project` → 409;
  `RunFilter.without_issue` (camelCase!); claim/MCP pomijają runy bez zgłoszenia; scheduled nie
  przyjmuje `intake`. Desktop bez zmian (chroni go filtr domyślny). Dashboard pokazuje runy bez
  zgłoszenia (panel.tsx obsługuje null).
- Na PR 5: `worker::take()` nie filtruje zgłoszenia, a `context()` woła `get_issue` z kluczem —
  dla intake potrzebny osobny kontekst; `create_for_project` ma odpowiadać 409 też bez ustawień
  serwera / gdy `intake` wyłączony; `check:messages` łapie tylko dosłowne `format!` w zdarzeniach.
- PR 4 (#19) zmergowany. Następny: PR 5 (`create_issues`, prompt intake, `report_duplicates`) od świeżego `origin/main`.
- Gotchas: `cargo fmt -p` przeformatowuje stary kod w testach → formatować pojedyncze pliki
  `rustfmt --edition 2021 <plik>`; typ podzadania lokalnie to „Subtask” (Jira: „Sub-task”).
- **PR 5 → #20** (`feat/agents-intake`), zmergowany jako 12e137e. **Backend intake (PR 1–5) gotowy.**
  - `CreateIssues` (nigdy nie jest zaufany), `on_by_default(Intake)=false`, `POST /projects/{key}/runs`:
    409 bez klucza, po wyczerpaniu limitu lub przy wyłączonym intake; `parentKey` musi być epikiem projektu.
  - `report_duplicates` zapisuje zdarzenie „Found existing issues”. Klucze w `related`, `possibleDuplicates`
    i duplikatach muszą być **z projektu runu** (`proposals::project_issue_key`), bo run widzą wszyscy z projektu.
  - **Odstępstwo od poprawki 8:** bez `tool_choice: any` (Sonnet/Opus 5.5 i Fable 5.2 zwracają 400)
    i bez zmiany listy `tools` w ostatnim kroku (łamie prefix-check thinking). Ostatni krok dostaje
    tylko notkę (`model::last_step_note`). Intake bez propozycji i bez raportu kończy się `failed`.
  - `decide`: nieudane zatwierdzenie nie nadpisuje już rozstrzygniętej propozycji (`failed`).
  - Web: etykieta i podgląd `create_issues` tylko do odczytu, `intake` w ustawieniach serwera, pl.
- Otwarte na PR 6+: edytor drzewa (TreeEditor) i formularz intake w UI. Dwa jednoczesne
  zatwierdzenia w projekcie z kluczami z Jiry mogą tam utworzyć drugi komplet zadań (trzeba
  blokować propozycję przed wywołaniem Jiry). Raport duplikatów nie blokuje kodem późniejszej propozycji.

### PR 6 (#21, squash 612def7): UI
- `WebModule.createModes` + zakładki w `CreateIssueDialog` (ukryte, gdy okno ma `defaults`: rodzic, sprint, kolumna).
- `modules/agents/web/intake.tsx`: `IntakeForm` (projekt, epik Q5, tekst ≤ 8000, model; powód, gdy serwer odmówi) i `IntakeDialog` dla /agents („Nowe z opisu”).
- runs.tsx: `TreeEditor` dla `create_issues` (epik wł./wył., tekst, typ, priorytet, kolejność, usuń/dodaj, odepnij parentKey i related), `Overlaps`, karty `Duplicates` w strumieniu, `RunCard.onRedo` („Utwórz mimo to” z dopiskiem / „Uzupełnij i uruchom ponownie”), Retry przekazuje `parentKey`.
- page.tsx: dwa zapytania (`/runs` i `withoutIssue=true`), scalone bez duplikatów po id.
- Sprawdzone ręcznie z fałszywym modelem (skrypt był w scratchpadzie: node HTTP na 127.0.0.1, `apiUrl` w ustawieniach).
- Otwarte: PR 7 (e2e), PR 8 (ewaluacja + `on_by_default(Intake)`), dwa otwarte punkty z PR 5 bez zmian.

### PR 5 open items → #22 (a091c61)
- `proposals::decide` holds the proposal (static set keyed by database path + id) while deciding: a second decision → 409 "This proposal is being decided by someone else". Test: fake key source held at a `Barrier` inside `create`.
- worker: `report_duplicates` after a proposal, or a proposal after a report, is refused (tool error to the model).

### PR 7 → #23 (edb0b71): e2e
- `e2e/support/fake-model.ts` (node http on 127.0.0.1:0, started in `beforeAll`), `e2e/tests/intake.e2e.ts`: create dialog → tree edit → approve; /agents → duplicate → "Create anyway". Settings put back after each test; skipped when the instance has its own key. Not run in CI.
- Gotchas: the textarea's accessible name includes the character count (match `/^What needs doing\?/`); Picker is `button`, not combobox; Vite listens on `localhost`, not 127.0.0.1.

### PR 8 → #24 (a4009b5): evaluation + on by default
- `modules/agents/tests/intake_eval.rs` (`#[ignore]`, `INTAKE_EVAL_API_KEY`, optional `INTAKE_EVAL_MODEL`). 3 Dec 2026, claude-sonnet-5-5: 10/10 found, 0/10 false alarms, 10/10 shape, $0.72, 43 s.
- `AgentRunKind::on_by_default` removed: `intake` is on unless an administrator saved a list of kinds without it.
- **Intake v1 done.** Later (§11 item 9): questions on the server, a comment on an existing issue, "to the active sprint", intake on runners.
