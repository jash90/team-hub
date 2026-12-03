/** Polish for the Tests (e2e) module's phrases. */
export const polish: Record<string, string> = {
  Tests: "Testy",
  passed: "zaliczony",
  failed: "niezaliczony",
  flaky: "niestabilny",
  skipped: "pominięty",
  error: "błąd",
  interrupted: "przerwany",
  blocked: "zablokowany",
  "not run yet": "jeszcze nie uruchomiony",
  unstable: "chwiejny",
  "Passed and failed by turns in its recent runs":
    "W ostatnich przebiegach na zmianę przechodził i nie przechodził",
  "Tests pass": "Testy przechodzą",
  "Tests fail": "Testy nie przechodzą",
  "Tests are flaky": "Testy są niestabilne",
  "Tests have not run": "Testy nie były uruchomione",
  "{count} failing": "niezaliczone: {count}",
  "{count} flaky": "niestabilne: {count}",
  "{count} passing": "zaliczone: {count}",
  "{count} attempts": "próby: {count}",
  "Recent runs, oldest first": "Ostatnie przebiegi, od najstarszego",
  "linked by hand": "powiązany ręcznie",
  "Unlink {key}": "Odłącz {key}",
  "Unlinked {key}": "Odłączono {key}",
  "Open the CI run": "Otwórz przebieg w CI",
  "All tests": "Wszystkie testy",
  "No test verifies this issue yet. Put {key} in a test’s title or tags and its results show up here.":
    "Żaden test nie sprawdza jeszcze tego zadania. Wpisz {key} w tytule albo tagach testu, a jego wyniki pojawią się tutaj.",
  "agent steps": "kroki agenta",
  "model calls": "wywołania modelu",
  "model cost": "koszt modelu",
  "Run {id}": "Przebieg {id}",
  Run: "Przebieg",
  Runs: "Przebiegi",
  "Latest run": "Ostatni przebieg",
  "Open run": "Otwórz przebieg",
  "All runs": "Wszystkie przebiegi",
  "The end-to-end test **{title}** fails.":
    "Test end-to-end **{title}** nie przechodzi.",
  File: "Plik",
  branch: "gałąź",
  Verifies: "Sprawdza",
  "Failing test: {title}": "Test nie przechodzi: {title}",
  "Created {key} and linked the test to it":
    "Utworzono {key} i powiązano z nim test",
  "Create bug": "Zgłoś błąd",
  "Create issue": "Utwórz zadanie",
  "The test is linked to the new issue, so its next results show up there.":
    "Test zostanie powiązany z nowym zadaniem, więc jego kolejne wyniki będą tam widoczne.",
  "Test linked": "Test powiązany",
  "Link test to an issue": "Powiąż test z zadaniem",
  Link: "Powiąż",
  "Issue key": "Klucz zadania",
  "A link made here stays through later runs. Tests are also linked on their own when a title or tag names an issue, like {key}-12.":
    "Powiązanie zrobione tutaj zostaje po kolejnych przebiegach. Testy wiążą się też same, gdy tytuł albo tag wymienia zadanie, na przykład {key}-12.",
  "Link to an issue…": "Powiąż z zadaniem…",
  "Forget this test": "Zapomnij ten test",
  "Forget this test?": "Zapomnieć ten test?",
  "“{title}” and its results are removed, with its links to issues. If a later run still has the test, it comes back.":
    "„{title}” i jego wyniki zostaną usunięte razem z powiązaniami z zadaniami. Jeśli test będzie w kolejnym przebiegu, wróci.",
  "Forget test": "Zapomnij test",
  "no issue": "bez zadania",
  Actions: "Akcje",
  All: "Wszystkie",
  Failing: "Niezaliczone",
  Flaky: "Niestabilne",
  "Without an issue": "Bez zadania",
  "Filter tests": "Filtruj testy",
  "No test is failing.": "Wszystkie testy przechodzą.",
  "No test matches.": "Żaden test nie pasuje.",
  Result: "Wynik",
  Test: "Test",
  "Recent runs": "Ostatnie przebiegi",
  "Last run": "Ostatni przebieg",
  "Remove this run": "Usuń ten przebieg",
  "Remove this run?": "Usunąć ten przebieg?",
  "Remove run": "Usuń przebieg",
  "End-to-end test runs of this project, and whether the behaviour each issue describes actually works.":
    "Przebiegi testów end-to-end tego projektu i to, czy zachowanie opisane w zadaniach naprawdę działa.",
  "No test run has arrived yet": "Nie dotarł jeszcze żaden przebieg testów",
  "How to send results": "Jak wysyłać wyniki",
  "Send test results": "Wysyłanie wyników testów",
  "Runs of the e2e testing framework arrive here as reports. Each needs an API token of somebody who may edit this project: make one in Settings → API tokens and keep it in your CI secrets as TEAM_HUB_TOKEN.":
    "Przebiegi frameworka testowego e2e trafiają tutaj jako raporty. Każdy wymaga tokenu API osoby, która może edytować ten projekt: utwórz go w Ustawienia → Tokeny API i trzymaj w sekretach CI jako TEAM_HUB_TOKEN.",
  "Address for reports": "Adres dla raportów",
  "Last run received {when}.": "Ostatni przebieg odebrano {when}.",
  "No run has been received yet.": "Nie odebrano jeszcze żadnego przebiegu.",
  "With the reporter: e2e.config.ts": "Z reporterem: e2e.config.ts",
  "Install it beside the framework with npm install --save-dev team-hub-e2e-reporter. It posts the finished run with its branch, commit and pull request, which it reads from the CI environment.":
    "Zainstaluj go obok frameworka poleceniem npm install --save-dev team-hub-e2e-reporter. Wysyła zakończony przebieg z gałęzią, commitem i pull requestem, które odczytuje ze środowiska CI.",
  "GitHub Actions step": "Krok GitHub Actions",
  "Without the reporter: post the JSON report":
    "Bez reportera: wyślij raport JSON",
  "Or the JUnit file": "Albo plik JUnit",
  "Optional query parameters: name, branch, commit, pr, ciUrl, and runId, which makes a repeated post of the same run harmless. The JSON report carries its own run id.":
    "Opcjonalne parametry zapytania: name, branch, commit, pr, ciUrl oraz runId, dzięki któremu ponowne wysłanie tego samego przebiegu niczego nie zmienia. Raport JSON ma własny identyfikator przebiegu.",
  "Linking tests to issues": "Wiązanie testów z zadaniami",
  "A test verifies the issues its title, its describe titles, its tags or its annotations name. A link can also be made by hand on the Tests page; it stays through later runs.":
    "Test sprawdza zadania wymienione w jego tytule, tytułach describe, tagach albo adnotacjach. Powiązanie można też zrobić ręcznie na stronie Testy; zostaje po kolejnych przebiegach.",
  "In queries:": "W zapytaniach:",
  "My issues with failing tests": "Moje zadania z niezaliczonymi testami",
  "Done, but a test that verifies it fails":
    "Ukończone, ale test, który je sprawdza, nie przechodzi",

  // ---- the page of a run ----
  "Start a job with “Run tests”, add the team-hub reporter to your e2e config, or post the report from CI.":
    "Uruchom testy przyciskiem „Uruchom testy”, dodaj reporter team-hub do konfiguracji e2e albo wyślij raport z CI.",
  "Its results, recordings and screenshots are removed. Tests fall back to what the run before said.":
    "Jego wyniki, nagrania i zrzuty ekranu zostaną usunięte. Testy wrócą do wyniku z poprzedniego przebiegu.",
  "Failed tests": "Niezaliczone",
  "Flaky tests": "Niestabilne",
  "Passed tests": "Zaliczone",
  "Skipped tests": "Pominięte",
  "Search tests, files, issues": "Szukaj testów, plików, zadań",
  "This run has no tests.": "Ten przebieg nie ma testów.",
  "Has a recording to watch": "Ma nagranie do obejrzenia",
  recording: "nagranie",
  "No recording; {count} screenshots": "Bez nagrania; zrzuty ekranu: {count}",
  "Nothing was recorded for this test": "Dla tego testu nic nie nagrano",
  "Ran again after a failed attempt; the last attempt decides the result.":
    "Uruchomiony ponownie po nieudanej próbie; o wyniku decyduje ostatnia próba.",
  "Job #{id} and its output": "Uruchomienie nr {id} i jego wyjście",

  // ---- test jobs ----
  "Run tests": "Uruchom testy",
  "Test jobs": "Uruchomienia testów",
  "Test job #{id}": "Uruchomienie testów nr {id}",
  "Waiting for a runner": "Czeka na runnera",
  "Taken by a runner": "Podjęte przez runnera",
  "Tests are running": "Testy trwają",
  "Job finished": "Zakończone",
  "Job failed": "Nie powiodło się",
  "Job cancelled": "Anulowane",
  "Stopping…": "Zatrzymywanie…",
  "Cloning the repository": "Klonowanie repozytorium",
  "Installing dependencies": "Instalowanie zależności",
  "Running the suite": "Uruchamianie testów",
  "Sending the report and recordings": "Wysyłanie raportu i nagrań",
  "What the runner is doing": "Co teraz robi runner",
  "Record every attempt": "Nagrywaj każdą próbę",
  "Record, keep the attempts that did not pass":
    "Nagrywaj, zachowaj próby, które nie przeszły",
  "Record the first retry only": "Nagrywaj tylko pierwsze powtórzenie",
  "No recording": "Bez nagrania",
  "The runner is told to stop": "Runner dostał polecenie zatrzymania",
  "A runner checks {repo} out, runs its e2e suite and sends back the report with its recordings.":
    "Runner pobiera {repo}, uruchamia testy e2e i odsyła raport razem z nagraniami.",
  "Branch, tag or commit": "Gałąź, tag albo commit",
  "Only these tests (optional)": "Tylko te testy (opcjonalnie)",
  "Only these tests": "Tylko te testy",
  "Test files, or a --grep pattern. Leave empty to run the whole suite.":
    "Pliki testów albo wzorzec --grep. Zostaw puste, aby uruchomić wszystkie testy.",
  Video: "Wideo",
  "Where it is carried out": "Gdzie ma być wykonane",
  "Any runner that fits": "Dowolny pasujący runner",
  "The first connected runner that tests this project takes the job.":
    "Uruchomienie podejmie pierwszy połączony runner, który testuje ten projekt.",
  "No runner that takes jobs from the queue is connected right now. The job waits until one connects.":
    "Żaden runner biorący uruchomienia z kolejki nie jest teraz połączony. Uruchomienie poczeka, aż któryś się połączy.",
  "{name} is not connected right now. The job waits for it.":
    "{name} nie jest teraz połączony. Uruchomienie na niego poczeka.",
  online: "dostępny",
  offline: "niedostępny",
  computer: "komputer",
  service: "usługa",
  "shared service": "wspólna usługa",
  "A shared runner checks the repository out with your own GitHub token; store it under Settings → My keys.":
    "Wspólny runner pobiera repozytorium Twoim własnym tokenem GitHuba; zapisz go w Ustawienia → Moje klucze.",
  "only what is sent to it": "tylko to, co do niego wysłano",
  "last seen {when}": "ostatnio widziany {when}",
  "No repository is set for this project’s tests.":
    "Testy tego projektu nie mają ustawionego repozytorium.",
  "Set it up": "Ustaw je",
  "A project administrator sets it in the project’s settings.":
    "Ustawia je administrator projektu w ustawieniach projektu.",
  "waits for {name}": "czeka na: {name}",
  "not connected": "niepołączony",
  Somebody: "Ktoś",
  "Cancel job": "Anuluj uruchomienie",
  "{count} under way": "w toku: {count}",
  "Show fewer": "Pokaż mniej",
  "Show all {count}": "Pokaż wszystkie ({count})",
  Output: "Wyjście",
  following: "na bieżąco",
  paused: "wstrzymane",
  "Newest lines": "Najnowsze wiersze",
  "Nothing has been written yet.": "Nic jeszcze nie wypisano.",
  "This job wrote nothing.": "To uruchomienie niczego nie wypisało.",
  "Earlier lines are gone: only the newest {count} are kept.":
    "Wcześniejszych wierszy już nie ma: przechowywane są tylko najnowsze ({count}).",
  "Open the results": "Otwórz wyniki",
  "The job waits for a runner to take it.":
    "Uruchomienie czeka, aż podejmie je runner.",
  Repository: "Repozytorium",
  Recording: "Nagrywanie",
  "video: {video}": "wideo: {video}",
  "trace: {trace}": "ślad: {trace}",
  "Asked for by": "Zlecił(a)",
  Runner: "Runner",
  Took: "Trwało",
  Started: "Rozpoczęto",

  // ---- the session of one result ----
  Error: "Błąd",
  "Also failed": "Zawiodło również",
  "also failed": "zawiodło również",
  locator: "lokator",
  expected: "oczekiwano",
  received: "otrzymano",
  "Attempt {number}": "Próba {number}",
  "Attempt {number} · passed": "Próba {number} · zaliczona",
  "Attempt {number} · failed": "Próba {number} · niezaliczona",
  "Attempt {number} · timed out": "Próba {number} · przekroczony czas",
  "Attempt {number} · interrupted": "Próba {number} · przerwana",
  "Attempt {number} · skipped": "Próba {number} · pominięta",
  "At failure": "W chwili błędu",
  "The runner has not sent this file": "Runner nie przysłał tego pliku",
  "The job is still at work; it may yet arrive.":
    "Uruchomienie jeszcze trwa; plik może dotrzeć.",
  "Open the picture in a new tab": "Otwórz obraz w nowej karcie",
  "The recording has not arrived": "Nagranie nie dotarło",
  "This attempt was not recorded": "Tej próby nie nagrano",
  "Turn video on in the project’s test settings, or when starting a job, to watch a test afterwards. A failed attempt still gets a screenshot.":
    "Włącz wideo w ustawieniach testów projektu albo przy uruchamianiu testów, aby potem obejrzeć test. Nieudana próba i tak dostaje zrzut ekranu.",
  Enlarge: "Powiększ",
  "The recording has not arrived; these are the screenshots.":
    "Nagranie nie dotarło; to są zrzuty ekranu.",
  "No recording; these are the screenshots the test took.":
    "Bez nagrania; to są zrzuty ekranu zrobione przez test.",
  Screenshots: "Zrzuty ekranu",
  Navigation: "Nawigacja",
  "What it read": "Co odczytał",
  "… and {count} more": "… i jeszcze {count}",
  "Screen after the step": "Ekran po kroku",
  "App log": "Log aplikacji",
  "Show this moment in the recording": "Pokaż tę chwilę na nagraniu",
  "Hide details": "Ukryj szczegóły",
  "Show details": "Pokaż szczegóły",
  "Closest on screen to what was asked for":
    "Najbliższe na ekranie temu, czego szukano",
  "The screen as text": "Ekran jako tekst",
  "{count} elements": "elementy: {count}",
  "Show what was on screen": "Pokaż, co było na ekranie",
  "step {number}": "krok {number}",
  "{count} older lines were not kept.":
    "Starszych wierszy nie zachowano ({count}).",
  Files: "Pliki",
  "No trace page was sent for this test. Trace pages are kept for failed tests unless the project’s test settings say “every test”.":
    "Dla tego testu nie przysłano strony śladu. Strony śladu są zachowywane dla nieudanych testów, chyba że w ustawieniach testów projektu wybrano „każdy test”.",
  "Trace page": "Strona śladu",
  Download: "Pobierz",
  Hide: "Ukryj",
  "Read it here": "Czytaj tutaj",
  "Every step with what it did, what the app logged, and the screen at failure, as the framework wrote it.":
    "Każdy krok z tym, co zrobił, logi aplikacji i ekran w chwili błędu, tak jak zapisał to framework.",
  Steps: "Kroki",
  "Space plays and pauses; the arrow keys go to the step before and after.":
    "Spacja odtwarza i wstrzymuje; strzałki przechodzą do poprzedniego i następnego kroku.",
  "space · ↑ ↓": "spacja · ↑ ↓",
  "No steps were recorded for this attempt.":
    "Dla tej próby nie zapisano kroków.",
  "{count} more steps were not kept.":
    "Kolejnych kroków nie zachowano ({count}).",
  "A JUnit report tells results, not steps":
    "Raport JUnit podaje wyniki, nie kroki",
  "This test never ran an attempt": "Ten test nie miał ani jednej próby",
  "There is no session to watch for this run. Post the framework’s JSON report, or run the tests as a job, to get the steps, the recording and the screenshots.":
    "Dla tego przebiegu nie ma sesji do obejrzenia. Wyślij raport JSON frameworka albo uruchom testy przyciskiem „Uruchom testy”, aby dostać kroki, nagranie i zrzuty ekranu.",

  // ---- the recording ----
  "This recording cannot be played here":
    "Tego nagrania nie da się tu odtworzyć",
  "The browser does not play this kind of video, or the file is damaged.":
    "Przeglądarka nie odtwarza takiego wideo albo plik jest uszkodzony.",
  "Download the recording": "Pobierz nagranie",
  "Recording of the test": "Nagranie testu",
  "Position in the recording": "Pozycja w nagraniu",
  Play: "Odtwórz",
  Pause: "Wstrzymaj",
  space: "spacja",
  "Recordings of this attempt": "Nagrania tej próby",
  "Recording {number} of {count}": "Nagranie {number} z {count}",
  "Playback speed": "Szybkość odtwarzania",
  "Full screen": "Pełny ekran",
  "The recording, step by step": "Nagranie krok po kroku",
  "Step by step": "Krok po kroku",
  "{made} of {count} pictures": "obrazy: {made} z {count}",
  "{count} pictures from the recording": "obrazy z nagrania: {count}",
  "Step {number} at {time}": "Krok {number}, {time}",

  // ---- the settings of a project's tests ----
  "Running the tests": "Uruchamianie testów",
  "A runner checks the repository out, installs the suite and runs it with recording on. Set the repository to let members start test jobs from the Tests page.":
    "Runner pobiera repozytorium, instaluje zależności testów i uruchamia je z włączonym nagrywaniem. Ustaw repozytorium, aby członkowie projektu mogli uruchamiać testy ze strony Testy.",
  "owner/name on GitHub. Leave empty to switch test jobs off.":
    "właściciel/nazwa na GitHubie. Zostaw puste, aby wyłączyć uruchamianie testów.",
  "What a job runs unless it names another.":
    "To, co jest testowane, jeśli przy uruchomieniu nie wskazano inaczej.",
  "Directory of the suite": "Katalog testów",
  "Where its package.json is, from the repository root. Empty for the root.":
    "Miejsce pliku package.json, licząc od katalogu głównego repozytorium. Puste oznacza katalog główny.",
  "Install command": "Polecenie instalacji",
  "Extra arguments for e2e run": "Dodatkowe argumenty dla e2e run",
  "Stop a job after (minutes)": "Zatrzymaj uruchomienie po (minuty)",
  "At most 240.": "Najwyżej 240.",
  "A recording lets people watch the test afterwards, step by step.":
    "Dzięki nagraniu można potem obejrzeć test krok po kroku.",
  "Trace pages": "Strony śladu",
  "A trace page for every test": "Strona śladu dla każdego testu",
  "A trace page for tests that did not pass":
    "Strona śladu dla testów, które nie przeszły",
  "No trace pages": "Bez stron śladu",
  Variables: "Zmienne",
  "Plain values the suite reads from its environment, such as the address of the app under test.":
    "Jawne wartości, które testy czytają ze środowiska, na przykład adres testowanej aplikacji.",
  "Variable name": "Nazwa zmiennej",
  "Variable value": "Wartość zmiennej",
  "Remove variable": "Usuń zmienną",
  "Add variable": "Dodaj zmienną",
  "None.": "Brak.",
  Secrets: "Sekrety",
  "Stored encrypted and never shown again. A runner receives them only when it takes a job of this project.":
    "Przechowywane w postaci zaszyfrowanej i nigdy więcej niepokazywane. Runner dostaje je tylko wtedy, gdy podejmuje uruchomienie testów tego projektu.",
  "will be removed": "zostanie usunięty",
  "will be replaced": "zostanie zastąpiony",
  "new, not saved yet": "nowy, jeszcze niezapisany",
  set: "ustawiony",
  "New value": "Nowa wartość",
  "New value of {name}": "Nowa wartość: {name}",
  Replace: "Zastąp",
  Undo: "Cofnij",
  "Secret name": "Nazwa sekretu",
  Value: "Wartość",
  "Secret value": "Wartość sekretu",
  "Add secret": "Dodaj sekret",
  "Save test settings": "Zapisz ustawienia testów",
  "Test settings saved": "Zapisano ustawienia testów",
  "Only a project administrator changes these settings.":
    "Te ustawienia zmienia tylko administrator projektu.",
  "Test suites (e2e)": "Testy e2e",
  // tests by module
  "{count} tests": "testy: {count}",
  "Without a module": "Bez modułu",
  // picking the tests a job runs
  "Tick modules, files or single tests. Tick none to run the whole suite.":
    "Zaznacz moduły, pliki albo pojedyncze testy. Bez zaznaczenia uruchomi się cały zestaw.",
  "Find a test or a file": "Szukaj testu lub pliku",
  "All shown": "Wszystkie widoczne",
  "Tests to run": "Testy do uruchomienia",
  "Its line is not known, so it runs only with its whole file.":
    "Nie znamy jego linii, więc uruchomi się tylko z całym plikiem.",
  "The tests appear here after the first full run. Until then, type a filter below.":
    "Testy pojawią się tu po pierwszym pełnym przebiegu. Do tego czasu wpisz filtr poniżej.",
  "The typed filter is used instead of the ticked tests.":
    "Zamiast zaznaczonych testów zostanie użyty wpisany filtr.",
  "Type a filter (advanced)": "Wpisz filtr (zaawansowane)",
  Filter: "Filtr",
  "Test files, folders, file:line, or a --grep pattern. Leave empty to run the whole suite.":
    "Pliki testów, katalogi, plik:linia albo wzorzec --grep. Zostaw puste, aby uruchomić cały zestaw.",
  "Filter:": "Filtr:",
  "Typed filter:": "Wpisany filtr:",
  "The whole suite runs.": "Uruchomi się cały zestaw.",
  "Too many single tests: the filter would be longer than {max} characters. Tick whole files or modules instead.":
    "Za dużo pojedynczych testów: filtr byłby dłuższy niż {max} znaków. Zaznacz całe pliki albo moduły.",
  "The ticked tests have no known line. Tick their whole file instead.":
    "Zaznaczone testy nie mają znanej linii. Zaznacz cały ich plik.",
  // watching a recording
  "How to watch": "Jak oglądać",
  "Whole recording": "Całe nagranie",
  "Space plays and pauses.": "Spacja odtwarza i wstrzymuje.",
  // a run's recordings, one test after another
  "Watch the whole run": "Obejrzyj cały przebieg",
  "Watch these recordings": "Obejrzyj te nagrania",
  "Recordings of the run": "Nagrania przebiegu",
  "{number} of {count}": "{number} z {count}",
  "Previous test": "Poprzedni test",
  "Next test": "Następny test",
  "Open this test": "Otwórz ten test",
  "The recording of this test has not arrived":
    "Nagranie tego testu nie dotarło",
  "Tests in the order they play": "Testy w kolejności odtwarzania",
  "The test": "Test",
  "The whole flow of this test": "Cały przebieg tego testu",
  "Now: {part}": "Teraz: {part}",
  "+ setup": "+ przygotowanie",
  "{setups} runs by itself before the tests that need it.":
    "Przygotowanie ({setups}) uruchomi się samo przed testami, które go potrzebują.",
  "Stages of the recording": "Etapy nagrania",
  "Nothing was recorded for this stage": "Z tego etapu nie ma nagrania",
  // ---- run tests: the branch first, then the tests found on it ----
  "1. Branch": "1. Branch",
  "2. Tests": "2. Testy",
  "2. Tests on {ref}": "2. Testy na {ref}",
  "A runner is finding the tests on this branch…":
    "Runner wyszukuje testy na tym branchu…",
  Branches: "Branche",
  "Find a branch": "Znajdź branch",
  "Find again": "Wyszukaj ponownie",
  "Find tests": "Znajdź testy",
  "Listing the tests": "Wyszukiwanie testów",
  "No branch matches.": "Żaden branch nie pasuje.",
  "No connected runner can list tests for this project: an up-to-date desktop app or runner can. The job waits for one.":
    "Żaden połączony runner nie umie wyszukać testów tego projektu: potrafi to aktualna aplikacja desktopowa albo runner. Zadanie czeka na taki runner.",
  "No tests were found on this branch.":
    "Na tym branchu nie znaleziono testów.",
  "Open the job": "Otwórz zadanie",
  "Pick a branch of {repo}: a runner finds its tests, you tick the ones to run.":
    "Wybierz branch repozytorium {repo}: runner znajdzie jego testy, a Ty zaznaczysz te do uruchomienia.",
  "Pick a branch to find its tests.": "Wybierz branch, aby znaleźć jego testy.",
  "Sending the tests found": "Wysyłanie znalezionych testów",
  "Skipped: {reason}": "Pominięty: {reason}",
  Stop: "Zatrzymaj",
  "Test list #{id}": "Lista testów #{id}",
  "The tests could not be listed.": "Nie udało się wyszukać testów.",
  "These are the tests the latest reports know, on any branch: some may not be on this one.":
    "To testy znane z ostatnich raportów, z dowolnego brancha: części może nie być na tym.",
  "Tick from the tests the reports know":
    "Zaznacz spośród testów znanych z raportów",
  "Try again": "Spróbuj ponownie",
  "Waiting for a runner to list the tests…":
    "Czekanie, aż runner wyszuka testy…",
  default: "domyślny",
  "test list": "lista testów",
  "{count} tests found in {commit}, {when}.":
    "Znalezione testy: {count}, w {commit}, {when}.",
  "{shown} of {count} branches shown. Type to find the others.":
    "Widoczne branche: {shown} z {count}. Wpisz nazwę, aby znaleźć pozostałe.",
};
