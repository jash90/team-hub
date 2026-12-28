/** Polish for the Jira import's phrases. */
export const polish: Record<string, string> = {
  // The issue panel.
  'Imported from Jira': 'Zaimportowane z Jiry',
  'open original': 'otwórz oryginał',
  'read {when}': 'odczytano {when}',

  // The settings tab.
  'Invite them': 'Zaproś te osoby',
  'Import from Jira': 'Importuj z Jiry',
  'Jira import': 'Import z Jiry',
  Connection: 'Połączenie',
  'Jira Cloud: the address of the site, the e-mail of an account and an API token of that account. Jira Server or Data Center: the address and a personal access token, without an e-mail. Nothing is changed in Jira unless sending is switched on for a project.':
    'Jira Cloud: adres witryny, e-mail konta i token API tego konta. Jira Server lub Data Center: adres i osobisty token dostępu, bez e-maila. W Jirze nic się nie zmienia, dopóki dla projektu nie włączysz wysyłania.',
  'Jira address': 'Adres Jiry',
  'E-mail': 'E-mail',
  'Only for Jira Cloud.': 'Tylko dla Jira Cloud.',
  Token: 'Token',
  'A token ending in {hint} is stored, encrypted. Leave blank to keep it.': 'Zapisany jest zaszyfrowany token kończący się na {hint}. Zostaw puste, aby go zachować.',
  'No token is stored. It is kept encrypted and never shown again.': 'Nie zapisano tokenu. Jest przechowywany zaszyfrowany i nigdy więcej nie jest pokazywany.',
  Save: 'Zapisz',
  Saved: 'Zapisano',
  'Test connection': 'Sprawdź połączenie',
  'Remove token': 'Usuń token',
  'Token removed': 'Token usunięty',
  'Connected.': 'Połączono.',
  "Jira Cloud goes through the organization's Atlassian connection, to {site}. The address, e-mail and token are not used.":
    'Jira Cloud działa przez połączenie organizacji z Atlassianem, z witryną {site}. Adres, e-mail i token nie są używane.',
  'An owner still has to choose the Atlassian site of this organization. Until then nothing is read from Jira or sent to it.':
    'Właściciel musi jeszcze wybrać witrynę Atlassiana dla tej organizacji. Do tego czasu nic nie jest odczytywane z Jiry ani do niej wysyłane.',
  'The connection to Atlassian has stopped working. Until an owner connects it again, nothing is read from Jira or sent to it; the API token is not used instead.':
    'Połączenie z Atlassianem przestało działać. Dopóki właściciel nie połączy go ponownie, nic nie jest odczytywane z Jiry ani do niej wysyłane; token API nie jest używany zamiast niego.',
  'Atlassian connection': 'Połączenie z Atlassianem',
  // Jira's webhooks (TEAM-57).
  'Jira Server and Data Center send no webhooks here: the tied projects read Jira every 5 minutes.':
    'Jira Server i Data Center nie wysyłają tu webhooków: powiązane projekty odczytują Jirę co 5 minut.',
  'Jira Cloud with an API token sends no webhooks here: the tied projects read Jira every 5 minutes. Connected to Atlassian, Jira says at once what changes.':
    'Jira Cloud z tokenem API nie wysyła tu webhooków: powiązane projekty odczytują Jirę co 5 minut. Po połączeniu z Atlassianem Jira od razu informuje o zmianach.',
  "Jira's webhooks are registered: Jira says at once what changes in the tied projects ({projects}), and they are also checked once an hour. The webhooks are refreshed a week before they run out on {expires}.":
    'Webhooki Jiry są zarejestrowane: Jira od razu informuje o zmianach w powiązanych projektach ({projects}), a dodatkowo są one sprawdzane raz na godzinę. Webhooki są odnawiane na tydzień przed wygaśnięciem, które nastąpi {expires}.',
  "Jira's webhooks are registered for the tied projects ({projects}), but none of them has said anything in the last 2 hours, so the projects read Jira every 5 minutes until one does. The webhooks are refreshed a week before they run out on {expires}.":
    'Webhooki Jiry są zarejestrowane dla powiązanych projektów ({projects}), ale przez ostatnie 2 godziny żaden nic nie przysłał, więc do następnej wiadomości projekty odczytują Jirę co 5 minut. Webhooki są odnawiane na tydzień przed wygaśnięciem, które nastąpi {expires}.',
  "Jira's webhooks are registered within a minute. Until then, the tied projects read Jira every 5 minutes.":
    'Webhooki Jiry zostaną zarejestrowane w ciągu minuty. Do tego czasu powiązane projekty odczytują Jirę co 5 minut.',
  "Jira's webhooks are not working: {reason}. Until then, the tied projects read Jira every 5 minutes.":
    'Webhooki Jiry nie działają: {reason}. Do tego czasu powiązane projekty odczytują Jirę co 5 minut.',
  'Refreshing them failed just now: {reason}. They keep working until they run out on {expires}, and the refresh is tried again within the hour.':
    'Ich odnowienie właśnie się nie powiodło: {reason}. Działają do wygaśnięcia, które nastąpi {expires}, a odnowienie zostanie ponowione w ciągu godziny.',
  'No project here is tied to a project of the Atlassian site, so no webhook is registered.':
    'Żaden projekt nie jest tu powiązany z projektem witryny Atlassiana, więc nie zarejestrowano żadnego webhooka.',
  'Tied projects left out of the webhooks: {count}. Jira takes no more webhooks from one person; they read Jira every 5 minutes.':
    'Powiązane projekty pominięte w webhookach: {count}. Jira nie przyjmie więcej webhooków od jednej osoby; odczytują Jirę co 5 minut.',
  "Jira's webhooks say at once what changes in it, and it is also read once an hour.":
    'Webhooki Jiry od razu informują o zmianach w nim, a dodatkowo jest odczytywany raz na godzinę.',
  'Read from Jira every 5 minutes.': 'Odczytywany z Jiry co 5 minut.',
  'Not read from Jira by itself: it came from a file or from another site than the Jira set up here.':
    'Nie jest sam odczytywany z Jiry: pochodzi z pliku albo z innej witryny niż ustawiona tu Jira.',
  'Jira last sent a change {when}.': 'Jira ostatnio przysłała zmianę {when}.',
  "Reconnect to Atlassian to grant {scopes}: the organization's connection was made before Jira needed them. Until then Jira Cloud uses the address, e-mail and token below.":
    'Połącz się ponownie z Atlassianem, aby przyznać {scopes}: połączenie organizacji powstało, zanim Jira ich potrzebowała. Do tego czasu Jira Cloud używa adresu, e-maila i tokenu poniżej.',
  "Reconnect to Atlassian to grant {scopes}: the organization's connection was made before Jira needed them. Until then nothing is read from Jira or sent to it.":
    'Połącz się ponownie z Atlassianem, aby przyznać {scopes}: połączenie organizacji powstało, zanim Jira ich potrzebowała. Do tego czasu nic nie jest odczytywane z Jiry ani do niej wysyłane.',
  'Remove the unused token': 'Usuń nieużywany token',
  "Jira Cloud can go through the organization's Atlassian connection instead of an API token; once it is connected, the token is no longer used.":
    'Jira Cloud może działać przez połączenie organizacji z Atlassianem zamiast tokenu API; po połączeniu token przestaje być używany.',
  'This is Jira Cloud: REST v3, texts in ADF.': 'To Jira Cloud: REST v3, teksty w formacie ADF.',
  'This is Jira Server or Data Center: REST v2, texts in wiki markup.': 'To Jira Server lub Data Center: REST v2, teksty w składni wiki.',
  'Version {version}.': 'Wersja {version}.',

  // Choosing a project.
  'Import a project': 'Importuj projekt',
  "Brings a project over with its issue keys, history, comments, work logs, links, sprints, versions and attachments. Each file of up to 25 MB comes along and counts toward the organization's storage; a larger one stays in Jira and is linked from the description.":
    'Przenosi projekt razem z kluczami zadań, historią, komentarzami, rejestrem czasu, powiązaniami, sprintami, wersjami i załącznikami. Każdy plik do 25 MB trafia tutaj i zajmuje miejsce organizacji; większy zostaje w Jirze, a opis zawiera odnośnik do niego.',
  Refresh: 'Odśwież',
  'Show projects': 'Pokaż projekty',
  'Asking Jira…': 'Pytam Jirę…',
  'The account behind the token sees no projects in Jira.': 'Konto, do którego należy token, nie widzi w Jirze żadnych projektów.',
  Key: 'Klucz',
  Project: 'Projekt',
  Issues: 'Zadania',
  'imported {when}': 'zaimportowano {when}',
  'key in use here': 'klucz jest tu zajęty',
  'Reading…': 'Czytam…',
  'Read again': 'Odczytaj ponownie',
  Choose: 'Wybierz',
  Sprints: 'Sprinty',
  Versions: 'Wersje',
  Components: 'Komponenty',
  Jira: 'Jira',
  'Jira’s board API did not answer, so sprints are taken from the issues themselves: sprints without issues are not imported.':
    'API tablic Jiry nie odpowiedziało, więc sprinty są odczytywane z samych zadań: sprinty bez zadań nie zostaną zaimportowane.',
  'This Jira has no “Story Points” field, so estimates are not imported.': 'Ta Jira nie ma pola „Story Points”, więc szacunki nie zostaną zaimportowane.',
  'Import {key}': 'Importuj {key}',
  'An import is running; wait for it to finish.': 'Trwa import; poczekaj, aż się zakończy.',

  // Where the import writes.
  'A new project {key} will be created; issues keep their keys, so {key}-123 stays {key}-123.':
    'Powstanie nowy projekt {key}; zadania zachowują klucze, więc {key}-123 pozostaje {key}-123.',
  '{key} was last imported {when}. Only issues changed in Jira since then are read; nothing is imported twice.':
    'Projekt {key} był ostatnio importowany {when}. Odczytywane są tylko zadania zmienione od tamtej pory w Jirze; nic nie jest importowane dwa razy.',
  '{key} was last imported {when}. Issues that are already here are updated; nothing is imported twice.':
    'Projekt {key} był ostatnio importowany {when}. Zadania, które już tu są, zostaną zaktualizowane; nic nie jest importowane dwa razy.',
  'Import into the existing project “{name}”': 'Importuj do istniejącego projektu „{name}”',
  'A project with the key {key} already exists here, with {issues}. Its own issues are left alone; where a key is taken, the issue from Jira is skipped and reported.':
    'Projekt o kluczu {key} już tu istnieje i ma {issues}. Jego własne zadania pozostają nietknięte; tam, gdzie klucz jest zajęty, zadanie z Jiry jest pomijane i wymieniane w raporcie.',
  'Read every issue again, not only those changed in Jira': 'Odczytaj wszystkie zadania ponownie, nie tylko zmienione w Jirze',
  'Overwrite local changes': 'Nadpisz lokalne zmiany',
  'Otherwise issues edited here since they were imported are skipped and listed in the report.':
    'W przeciwnym razie zadania edytowane tutaj po imporcie są pomijane i wymieniane w raporcie.',

  // The mapping.
  Board: 'Tablica',
  'Scrum plans work in sprints; kanban shows one continuous flow. It can be changed later in the project settings.':
    'Scrum planuje pracę w sprintach; kanban pokazuje jeden ciągły przepływ. Można to później zmienić w ustawieniach projektu.',
  Statuses: 'Statusy',
  'In workflow order. Statuses given the same name here become one status; the history keeps every move between different statuses, with its original time and author.':
    'W kolejności przepływu pracy. Statusy, którym nadasz tu tę samą nazwę, stają się jednym statusem; historia zachowuje każde przejście między różnymi statusami, z pierwotnym czasem i autorem.',
  'In Jira': 'W Jirze',
  'Name here': 'Nazwa tutaj',
  'Counts as': 'Liczy się jako',
  'To do': 'Do zrobienia',
  'In progress': 'W toku',
  Done: 'Gotowe',
  'Issue types': 'Typy zadań',
  'Epics hold stories, tasks and bugs; those hold subtasks. A parent that does not fit that order is left out and named in the report.':
    'Epiki zawierają historyjki, zadania i błędy, a te zawierają podzadania. Zadanie nadrzędne, które nie pasuje do tego porządku, jest pomijane i wymieniane w raporcie.',
  Level: 'Poziom',
  'Epic: holds other issues': 'Epik: zawiera inne zadania',
  'Ordinary issue': 'Zwykłe zadanie',
  'Subtask: part of an issue': 'Podzadanie: część zadania',
  Priorities: 'Priorytety',
  'Priority here': 'Priorytet tutaj',
  People: 'Osoby',
  'Matched to accounts here by e-mail address. People who appear only in comments or in the history are matched the same way while importing.':
    'Dopasowani do tutejszych kont po adresie e-mail. Osoby, które występują tylko w komentarzach lub w historii, są dopasowywane tak samo podczas importu.',
  'Account here': 'Konto tutaj',
  'Nobody here yet': 'Nie ma tu jeszcze takiej osoby',
  deactivated: 'dezaktywowane',
  'Jira did not list the people of this project; they are matched by e-mail address while importing.':
    'Jira nie podała listy osób z tego projektu; zostaną dopasowane po adresie e-mail podczas importu.',
  'Create accounts for people who have none here': 'Utwórz konta osobom, które ich tu nie mają',
  '{count} of the people listed': '{count} spośród wymienionych osób',
  'The accounts are switched off and have no password, so nobody can sign in with them; they keep the names on comments, history and assignments. Without them, only the names are kept, as text.':
    'Konta są wyłączone i nie mają hasła, więc nikt się na nie nie zaloguje; dzięki nim przy komentarzach, w historii i przypisaniach zostają nazwiska. Bez nich zachowane zostaną tylko same nazwiska, jako tekst.',

  // The CSV path.
  'Import a CSV file': 'Importuj plik CSV',
  'For when there is no API access. In Jira, search for the project’s issues and choose Export → CSV (all fields). A file has no history: each issue gets one status change, at the time it was resolved or last updated.':
    'Na wypadek braku dostępu do API. W Jirze wyszukaj zadania projektu i wybierz Eksport → CSV (wszystkie pola). Plik nie zawiera historii: każde zadanie dostaje jedną zmianę statusu, z chwili rozwiązania lub ostatniej aktualizacji.',
  'CSV file': 'Plik CSV',
  'Choose a file': 'Wybierz plik',
  'Choose another file': 'Wybierz inny plik',
  'Project in the file': 'Projekt w pliku',
  'Project name': 'Nazwa projektu',
  'Rows that need a look': 'Wiersze, którym warto się przyjrzeć',
  Columns: 'Kolumny',
  'Jira repeats a column for every value of a field with several (labels, sprints, comments); each of them is read.':
    'Jira powtarza kolumnę dla każdej wartości pola, które ma ich kilka (etykiety, sprinty, komentarze); odczytywana jest każda z nich.',
  Column: 'Kolumna',
  Example: 'Przykład',
  'Read as': 'Odczytaj jako',
  '(no name)': '(bez nazwy)',
  'Hide the columns that are not imported': 'Ukryj kolumny, które nie są importowane',
  'Show the 1 column that is not imported': 'Pokaż 1 kolumnę, która nie jest importowana',
  'Show the {count} columns that are not imported': 'Pokaż kolumny, które nie są importowane ({count})',
  'Not imported': 'Nie importuj',
  'Issue key': 'Klucz zadania',
  'Issue id in Jira': 'Identyfikator zadania w Jirze',
  'Project key': 'Klucz projektu',
  Summary: 'Tytuł',
  Description: 'Opis',
  'Issue type': 'Typ zadania',
  Status: 'Status',
  'Status category': 'Kategoria statusu',
  Priority: 'Priorytet',
  Assignee: 'Wykonawca',
  'Assignee (account id)': 'Wykonawca (identyfikator konta)',
  Reporter: 'Zgłaszający',
  'Reporter (account id)': 'Zgłaszający (identyfikator konta)',
  Created: 'Utworzone',
  Updated: 'Zmienione',
  Resolved: 'Rozwiązane',
  'Due date': 'Termin',
  Labels: 'Etykiety',
  'Fix version': 'Wersja',
  Sprint: 'Sprint',
  'Story points': 'Punkty',
  'Original estimate (seconds)': 'Pierwotny szacunek (sekundy)',
  'Parent (id or key)': 'Zadanie nadrzędne (identyfikator lub klucz)',
  'A comment': 'Komentarz',
  'Work log': 'Czas pracy',
  Attachment: 'Załącznik',
  'Link from another issue': 'Powiązanie z innego zadania',
  'Link to another issue': 'Powiązanie do innego zadania',

  // Progress and the report.
  'Importing {key}': 'Import {key} trwa',
  'Import of {key}': 'Import {key}',
  'Import of {key} finished': 'Import {key} zakończony',
  'The import stops after the issues it is on': 'Import zatrzyma się po zadaniach, nad którymi właśnie pracuje',
  Cancel: 'Anuluj',
  Close: 'Zamknij',
  Progress: 'Postęp',
  '{when}, from {source}': '{when}, źródło: {source}',
  'a CSV file': 'plik CSV',
  '{done} of {issues}': '{issues}, przetworzono {done}',
  'Waiting to start': 'Czeka na rozpoczęcie',
  'Connecting to Jira': 'Łączenie z Jirą',
  'Creating the project: statuses, types, components, versions, sprints': 'Tworzenie projektu: statusy, typy, komponenty, wersje, sprinty',
  'Importing issues': 'Importowanie zadań',
  'Connecting parents and links': 'Łączenie zadań nadrzędnych i powiązań',
  Finished: 'Zakończono',
  'waiting to start': 'czeka na start',
  importing: 'trwa import',
  imported: 'zaimportowano',
  'import failed': 'import nieudany',
  'import cancelled': 'import anulowany',
  Unchanged: 'Bez zmian',
  Skipped: 'Pominięte',
  Failed: 'Nieudane',
  Comments: 'Komentarze',
  'History entries': 'Wpisy historii',
  'Work logs': 'Wpisy czasu pracy',
  Links: 'Powiązania',
  'People matched': 'Dopasowane osoby',
  'Accounts created': 'Utworzone konta',
  'Accounts created, switched off:': 'Utworzone, wyłączone konta:',
  'Could not be mapped as it was': 'Nie dało się przenieść bez zmian',
  'Open {key}': 'Otwórz {key}',
  Backlog: 'Backlog',
  'Past imports': 'Wcześniejsze importy',
  When: 'Kiedy',
  Report: 'Raport',

  // Two-way sync with Jira (TEAM-86: named as sync both ways, not as sending).
  'Sync with Jira': 'Synchronizacja z Jirą',
  'For a project imported from Jira Cloud. Changes in Jira are then read every few minutes, and changes here are sent within seconds. Comments and work logs are added by the account of the token and say who wrote them.':
    'Dla projektu zaimportowanego z Jira Cloud. Zmiany w Jirze są wtedy odczytywane co kilka minut, a zmiany stąd wysyłane w ciągu sekund. Komentarze i wpisy czasu pracy dodaje konto, do którego należy token, z podpisem autora.',
  'synced both ways': 'synchronizacja w obie strony',
  'only read from Jira': 'tylko odczyt z Jiry',
  'Synchronise now': 'Synchronizuj teraz',
  'Read from Jira only': 'Tylko odczyt z Jiry',
  'Sync both ways': 'Synchronizuj w obie strony',
  'Switched on by': 'Włączone przez',
  'Last read from Jira': 'Ostatni odczyt z Jiry',
  'Waiting to be sent': 'Czeka na wysłanie',
  'To decide': 'Do rozstrzygnięcia',
  'Not accepted by Jira': 'Nieprzyjęte przez Jirę',
  'Changed here and in Jira': 'Zmienione tutaj i w Jirze',
  'Nothing is sent or overwritten until somebody chooses which value stays.': 'Dopóki ktoś nie wybierze, która wartość zostaje, nic nie jest wysyłane ani nadpisywane.',
  What: 'Co',
  Here: 'Tutaj',
  Why: 'Dlaczego',
  nothing: 'nic',
  'the project': 'projekt',
  'Send this one to Jira': 'Wyślij tę do Jiry',
  'Take the one in Jira': 'Weź tę z Jiry',
  'The value stays here. It is sent again once it is changed, or at your word.': 'Wartość zostaje tutaj. Zostanie wysłana ponownie po kolejnej zmianie albo na Twoje polecenie.',
  'Try again': 'Spróbuj ponownie',
  'Only here, and not sent to Jira: {keys}': 'Tylko tutaj, niewysyłane do Jiry: {keys}',
  // Keys of issues made here, and keys Jira gave that are taken here (TEAM-85).
  'Issues made here get their keys from Jira.': 'Zadania tworzone tutaj dostają klucze z Jiry.',
  'Issues made here get keys from {first} up. Jira gives none of them while its own numbers stay below {first}, so they do not take the key of an issue made in Jira.':
    'Zadania tworzone tutaj dostają klucze od {first} w górę. Jira nie nadaje żadnego z nich, dopóki jej własne numery są niższe niż {first}, więc nie zajmują klucza zadania utworzonego w Jirze.',
  'Not read from Jira: the key is taken here': 'Nieodczytane z Jiry: klucz jest tu zajęty',
  "Jira gave these keys to issues of its own, but an issue made here already has each of them, so they are not read. Each read of Jira tries again; once the issue here is deleted, Jira's comes with the next read.":
    'Jira nadała te klucze własnym zadaniom, ale każdy z nich ma już zadanie utworzone tutaj, więc nie są odczytywane. Każdy odczyt z Jiry próbuje ponownie; gdy zadanie tutaj zostanie usunięte, zadanie z Jiry pojawi się przy następnym odczycie.',
  'Key in Jira': 'Klucz w Jirze',
  'Issue here': 'Zadanie tutaj',
  'Waiting since': 'Czeka od',
  'Go back to only reading Jira?': 'Wrócić do samego odczytu z Jiry?',
  'Sync with Jira both ways?': 'Synchronizować z Jirą w obie strony?',
  'What was not sent yet stays only here. What was sent stays in Jira.': 'To, czego jeszcze nie wysłano, zostanie tylko tutaj. To, co wysłano, zostanie w Jirze.',
  'From now on every change to the issues of {key} is made in Jira too, with the account of the token. New issues get their keys from Jira, so they cannot be created while Jira does not answer. What is only here now stays only here, and nothing deleted here is deleted in Jira.':
    'Od tej chwili każda zmiana w zadaniach projektu {key} trafi też do Jiry, z konta, do którego należy token. Nowe zadania dostaną klucze z Jiry, więc nie da się ich utworzyć, gdy Jira nie odpowiada. To, co teraz jest tylko tutaj, tylko tutaj zostanie, a usunięcie tutaj niczego w Jirze nie usuwa.',
  Parent: 'Zadanie nadrzędne',
  'Original estimate': 'Szacowany czas',
  Component: 'Komponent',
  Link: 'Powiązanie',
  'Order on the board': 'Kolejność na tablicy',
  'Board or backlog': 'Tablica albo backlog',
  'The issue': 'Zadanie',
  'Changed at the same time': 'Zmienione w tym samym czasie',

  // A new project from Jira, copied once or kept in sync, and letting go of Jira (TEAM-65).
  'From Jira': 'Z Jiry',
  'A project of Jira’s with its issue keys, history, comments and sprints, copied once or kept in sync.':
    'Projekt z Jiry z kluczami zadań, historią, komentarzami i sprintami, skopiowany raz albo synchronizowany.',
  'Jira is not connected yet: its address and a token go in the settings first.': 'Jira nie jest jeszcze połączona: najpierw wpisz jej adres i token w ustawieniach.',
  'Connect Jira': 'Połącz z Jirą',
  Afterwards: 'Potem',
  'Copy once': 'Skopiuj raz',
  'When the import is done, the project has no tie to Jira: nothing is read from there or sent there again.':
    'Po imporcie projekt nie jest już powiązany z Jirą: nic nie jest stamtąd odczytywane ani tam wysyłane.',
  'Keep in sync': 'Synchronizuj',
  'Changes made here are sent to Jira with the account of the token, and changes made in Jira come here every few minutes.':
    'Zmiany wprowadzone tutaj trafiają do Jiry z konta tokenu, a zmiany z Jiry pojawiają się tu co kilka minut.',
  'Only Jira Cloud takes changes; this is Jira Server or Data Center.': 'Zmiany przyjmuje tylko Jira Cloud; to jest Jira Server lub Data Center.',
  'Copy {key} from Jira': 'Skopiuj {key} z Jiry',
  'Import {key} and keep it in sync': 'Importuj {key} i synchronizuj',
  'The import goes on if you close this window; its report is in the Jira settings.': 'Import trwa dalej, nawet jeśli zamkniesz to okno; jego raport jest w ustawieniach Jiry.',
  Back: 'Wstecz',
  'Let go of Jira': 'Odłącz od Jiry',
  'Let go of Jira?': 'Odłączyć od Jiry?',
  '{key} keeps its issues, comments, history and sprints as its own, and nothing ties it to Jira any more: it is not brought up to date from there, and nothing is sent there. This cannot be undone.':
    '{key} zachowa zadania, komentarze, historię i sprinty jako własne i nie będzie już powiązany z Jirą: nie będzie stamtąd aktualizowany i nic nie będzie tam wysyłane. Tego nie można cofnąć.',
  'Some issues did not come through; they are listed below and in the report in the Jira settings.':
    'Niektóre zadania nie zostały zaimportowane; są wymienione poniżej i w raporcie w ustawieniach Jiry.',
  'Open the project': 'Otwórz projekt',
};
