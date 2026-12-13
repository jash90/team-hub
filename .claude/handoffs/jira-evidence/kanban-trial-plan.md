# Próba przeniesień tablica ↔ backlog na prawdziwej Jirze

Nic z tego nie zostało wykonane. Każdy zapis wymaga zgody właściciela. Nigdy na AT (tablica 67)
ani THSYNC (439, sprinty włączone).

## 0. Dlaczego nowy projekt

Tablice `simple` z backlogiem i bez sprintów mają też FOR, MA, FL, AG, AK, AV, AP, CLEAN, SP, CIT, DEVOPS
(odczyt 1.12.2026), ale to prawdziwe projekty. TEST (370) ma backlog wyłączony i drugą tablicę (372).
Dlatego jednorazowy projekt, który po próbie trafia do kosza.

## 0a. Odczyt AT poprawionym klientem (wykonany 1.12.2026 na c846089: zgodny z oczekiwanym)

W jednorazowym klonie: `git apply kanban-probe.patch`, `JIRA_BASE`, `JIRA_LOGIN`, `KV_JIRA` w środowisku, osobny
`CARGO_TARGET_DIR`, `cargo test -p hub-mod-jira --lib -- --ignored --nocapture reads_the_board`. Klient w klonie
przerywa przy każdym żądaniu innym niż GET. Oczekiwane: backlog Ok(true), sprinty Ok(false), ok. 438 w backlogu,
ok. 22 poza nim (15 standardowych i 7 epików). Błąd w `waiting` blokuje wdrożenie.

## 1. Przygotowanie (właściciel, w UI Jiry, ok. 5 minut)

1. Projekty → Utwórz → Kanban → **zarządzany przez zespół**. Nazwa `TeamHub kanban trial`, klucz `THKAN`.
2. Ustawienia projektu → Funkcje: **Backlog włączony, Sprinty wyłączone**.
3. Kolumny tablicy, w tej kolejności, każda z jednym statusem: `Do zrobienia`, `W toku`, `Gotowe`, `Odrzucone`.
4. Zgłoszenia typu Zadanie:

| Klucz | Gdzie | Status | Do przypadku |
|---|---|---|---|
| THKAN-1 | backlog | Do zrobienia | A |
| THKAN-2 | backlog | W toku | B (najważniejszy) |
| THKAN-3 | tablica | W toku | C |
| THKAN-4 | tablica | W toku | D |
| THKAN-5 | backlog | Do zrobienia | E |
| THKAN-6 | tablica | Gotowe | F |
| THKAN-7 | backlog | Gotowe | F |
| THKAN-8 | tablica | Odrzucone | G (ostatnia kolumna) |
| THKAN-9 | tablica | Do zrobienia | H |

5. Dostęp konta serwera do projektu: przeglądanie, edycja, przenoszenie. Nic więcej.

## 2. Wywołania

Sekret: keyvault `jira` → `/tmp/kv_secrets/jira.env`, login z ustawień Jiry w TeamHub. `BASE` to adres z tych
samych ustawień. Wspólne nagłówki (te, które wysyła klient): `Authorization: Basic …`,
`Accept: application/json`, `Accept-Language: en`, `X-Force-Accept-Language: true`,
przy POST `Content-Type: application/json`.

Skrypt: `kanban_trial.py` obok tego pliku (`read`/`board`/`backlog KLUCZ`). Wysyła tylko z `--write`, tylko dla
kluczy `THKAN-<n>` i nigdy na tablice 67 ani 439. Przypadki E (zmiana statusu) i H (dwa klucze) wykonać ręcznie
wywołaniem z tabeli. Skryptu nie uruchomiono na prawdziwej Jirze. Numer tablicy:
`GET /rest/agile/1.0/board?projectKeyOrId=THKAN` → dokładnie jedna, `type = simple`. Inaczej stop.

Odczyt `S(key)` przed i po każdym przypadku:
- `GET /rest/api/3/issue/{key}?fields=status,updated&expand=changelog` → status (id), `updated`, nowe wpisy
  historii: id, autor, pole, skąd, dokąd
- `GET /rest/agile/1.0/board/{b}/backlog?fields=key&startAt=0&maxResults=100&jql=J` → czy klucz jest w backlogu; `total` = liczba pozycji
- `GET /rest/agile/1.0/board/{b}/configuration` → kolumna statusu (raz)

`J` (zakodowane w adresie): `(statusCategory != Done OR resolved >= -15d OR statusCategoryChangedDate >= -15d)`

Odczyt „po" powtarzać co 10 s aż do zgodności, najwyżej 5 minut; zapisać, po ilu sekundach lista
i wyszukiwarka (`GET /rest/api/3/search/jql?fields=key&maxResults=100&jql=project = "THKAN" AND J AND status NOT IN (<id ostatniej kolumny>) ORDER BY Rank ASC`) pokazały zmianę.

Zapis: `POST /rest/agile/1.0/board/{b}/issue` lub `POST /rest/agile/1.0/backlog/{b}/issue`,
ciało `{"issues":["THKAN-n"]}`. Zapisać kod odpowiedzi i treść.

## 3. Przypadki

| # | Co | Wywołanie | Pytanie |
|---|---|---|---|
| A | Backlog → tablica, pierwsza kolumna | board, THKAN-1 | kod odpowiedzi; czy przeniesione |
| B | Backlog → tablica, status `W toku` | board, THKAN-2 | **czy status wrócił do `Do zrobienia`** |
| C | Tablica → backlog, status `W toku` | backlog, THKAN-3 | czy status się zmienił |
| D | Na tablicę, gdy już na niej jest, `W toku` | board, THKAN-4 | czy status się zmienił, czy jest wpis w historii |
| E | Przeniesienie, a potem zmiana statusu na `W toku` (kolejność z kodu) | board THKAN-5; `GET /rest/api/3/issue/THKAN-5/transitions`; `POST` tamże z `{"transition":{"id":"<id przejścia, którego to.name = W toku>"}}` | czy zostaje `W toku` |
| F | Zakończone w obie strony | backlog THKAN-6, board THKAN-7 | czy ukryte zakończone da się przenieść |
| G | Ostatnia kolumna | backlog THKAN-8 | czy backlog API coś o nim mówi; co widać w UI |
| H | Odmowa | board, `THKAN-999` (nie istnieje), potem board z `["THKAN-9","THKAN-999"]` | 207 z `entries[].status` czy 4xx |

Przed F i G: zrzut UI tablicy i backlogu (właściciel), żeby wiadomo było, co Jira **pokazuje**.

## 4. Kryterium

- **Wysyłanie można włączyć**, gdy A–D i F: kod 204 (lub 207 bez błędów), zgłoszenie zmieniło stronę w ciągu
  2 minut (`LAG_MINUTES`), status i historia bez zmian.
- **B zmienia status**: nie włączać wysyłania na AT. Decyzja właściciela: zostać przy odczycie albo
  odtwarzać status po przeniesieniu (dwa wpisy w historii Jiry na każdy ruch).
- **C lub D zmienia status**: nie włączać.
- **Lista spóźnia się ponad 2 minuty**: podnieść `LAG_MINUTES` i powtórzyć A.
- **H odpowiada inaczej niż 207/4xx**: poprawić rozpoznawanie odmowy w `Client::place`.

## 5. Potem, przez TeamHub (osobna zgoda, dopiero gdy 4 wypadło dobrze)

Lokalny serwer z gałęzi `kanban-backlog` na pustym katalogu danych. To jedyny punkt, w którym lokalny serwer
łączy się z prawdziwą Jirą, więc importować **tylko** THKAN i przed włączeniem zapisu sprawdzić
`GET /api/m/jira/write-back`: na liście ma być wyłącznie THKAN. Import, tryb kanban, włączenie zapisu,
jedna runda: podział zgodny z UI Jiry, zero zapisów. Potem po jednym przeniesieniu w każdą stronę i jedno
w Jirze; drugi odczyt po 5 minutach bez dalszych zmian.

## 6. Sprzątanie

1. Wyłączyć zapis THKAN w lokalnym TeamHub, zatrzymać serwer, skasować katalog danych.
2. Właściciel: Ustawienia projektu THKAN → Przenieś do kosza (Jira usuwa trwale po 60 dniach).
3. `rm -f /tmp/kv_secrets/jira.env`.
4. Wyniki dopisać do `.claude/handoffs/kanban-backlog.md` (kody, statusy, opóźnienie; bez tokenu i loginu).
