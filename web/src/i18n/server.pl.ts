/**
 * Polish for what the server says. The server writes English (error messages, notification
 * texts, the status lines of agent runs, import reports); `translateServer` in `server.ts`
 * puts it into Polish on arrival, with these two tables. The keys are the server's texts,
 * letter for letter; `npm run build` checks them against the Rust sources both ways
 * (`scripts/check-server-messages.mjs`), so a new message without Polish, or an entry whose
 * English no longer exists, stops the build.
 *
 * `exact` holds whole texts, and the short phrases the server puts into longer ones
 * ("Project" in "Project not found"). Those phrases are written the way they read after a
 * colon or in brackets, in the nominative, because that is where the patterns put them.
 *
 * `patterns` holds texts with variable parts. In a key, `{name}` stands for a variable part;
 * the name is free, except that `{key}` stands for an issue key such as WEB-12 and matches
 * nothing else. In the Polish, `{name}` puts the part back as it came (names, titles, what
 * people wrote), and `{t:name}` translates it first (for a part that is itself one of the
 * server's phrases or messages). Polish is phrased so that a part never needs declension:
 * "Nie znaleziono: projekt", not "Nie znaleziono projektu".
 *
 * This file imports nothing: the build's check loads it as it is.
 */
export const exact: Record<string, string> = {
  'Select a connected repository, a branch and one to six source files, and allow sharing them with the model': 'Wybierz połączone repozytorium, gałąź i od 1 do 6 plików źródłowych oraz wyraź zgodę na przekazanie ich modelowi',
  'Repository verification failed. Check access, branch, file paths and the 64 KiB total limit. No draft was made.': 'Weryfikacja repozytorium nie powiodła się. Sprawdź dostęp, gałąź, ścieżki i łączny limit 64 KiB. Propozycja nie powstała.',
  'Only the server can verify repository files for this run': 'Tylko serwer może sprawdzić pliki repozytorium w tym uruchomieniu',
  'Cannot list source files. Check your GitHub account, connected repository and branch.': 'Nie można pobrać listy plików. Sprawdź konto GitHub, połączone repozytorium i gałąź.',
  'The branch changed after file selection. Find the files again and confirm the new commit.': 'Po wybraniu plików gałąź uległa zmianie. Wyszukaj pliki ponownie i potwierdź nowy commit.',
  'The AI provider changed. Please confirm file sharing again.': 'Dostawca AI się zmienił. Potwierdź ponownie udostępnienie plików.',
  'The model could not process the repository snapshot': 'Model nie mógł przetworzyć pobranych plików repozytorium',
  'Repository verification requested': 'Zlecono sprawdzenie repozytorium',
  'Repository snapshot loaded': 'Pobrano pliki ze wskazanej wersji repozytorium',
  'The model quoted source or did not confirm the requested commit. Its response was discarded.': 'Model przytoczył kod lub nie potwierdził wybranego commitu. Odpowiedź odrzucono.',
  'Choose a valid work date or a timestamp with a time zone': 'Podaj poprawną datę pracy lub datę i godzinę ze strefą czasową',
  'The timesheet week must start on Monday': 'Tydzień rozliczeniowy musi zaczynać się w poniedziałek',
  'This timesheet is awaiting approval, approved or locked': 'Ta karta czeka na zatwierdzenie, została zatwierdzona lub jest zablokowana',
  'You can submit or withdraw only your own time': 'Możesz zgłaszać i wycofywać tylko własny czas pracy',
  'Another project administrator must review your time': 'Twój czas musi zweryfikować inny administrator projektu',
  'There is no time to submit for this week': 'W tym tygodniu nie ma czasu do zgłoszenia',
  'This timesheet cannot make that change': 'Ta zmiana jest niedostępna w obecnym stanie karty czasu',
  'You can edit only your own work logs': 'Możesz edytować tylko własne wpisy czasu',
  'Check the duration and billable minutes': 'Sprawdź czas pracy i minuty do rozliczenia',
  'Choose small, non-sensitive text files from the connected branch': 'Wybierz małe pliki tekstowe bez poufnych danych z podłączonej gałęzi.',
  'Link a GitHub account with read access to this repository': 'Połącz konto GitHub z prawem odczytu tego repozytorium.',
  "Restricted tasks require a browser session": "Zadania poufne wymagają sesji przeglądarkowej.",
  "Check the restricted task and its readers": "Sprawdź dane zadania poufnego i listę odbiorców.",
  "Check the planning fields and dates": "Sprawdź dane planu i daty.",
  "An initiative update is due": "Czas na aktualizację inicjatywy.",
  'Choose a fix version before entering this status': 'Przed przejściem do tego statusu wybierz wersję naprawy.',
  // ---- limits set by the instance's administrator ----
  'The administrator of this instance has turned AI off for this organization': 'Administrator tej instancji wyłączył AI w tej organizacji',
  'The monthly ceiling is an amount in US dollars': 'Miesięczny pułap to kwota w dolarach USA',
  'The number of agent runs at once': 'Liczba zleceń agentów naraz',
  'The number of comparisons at once': 'Liczba porównań naraz',
  'The most tokens of a run': 'Najwięcej tokenów na zlecenie',
  'The most tokens of an answer': 'Najwięcej tokenów na odpowiedź',
  'The most steps of a run': 'Najwięcej kroków na zlecenie',
  'The number of mails a second': 'Liczba maili na sekundę',
  'The number of invitations a day': 'Liczba zaproszeń na dzień',
  'The limit of people': 'Limit osób',
  'The limit of projects': 'Limit projektów',
  'The default storage quota in bytes': 'Domyślny limit miejsca na pliki w bajtach',
  // ---- Organizations ----
  'This person is already in this organization': 'Ta osoba już jest w tej organizacji',
  'Nobody in this organization has that address, and only its owners invite new people': 'Nikt w tej organizacji nie ma tego adresu, a nowe osoby zapraszają tylko jej właściciele',
  'This invitation is for another account': 'To zaproszenie jest dla innego konta',
  'Sign in with the invited account to accept this invitation': 'Zaloguj się na zaproszone konto, aby przyjąć to zaproszenie',
  'Sign in with the invited account to accept this invitation; if you cannot, ask whoever runs the server for a link to set a password':
    'Zaloguj się na zaproszone konto, aby przyjąć to zaproszenie; jeśli nie możesz, poproś osobę, która zarządza serwerem, o link do ustawienia hasła',
  'Only the person changes their own name': 'Imię i nazwisko zmienia tylko ta osoba',
  'Another organization on this instance uses this installation; it has to disconnect it first':
    'Tej instalacji używa inna organizacja na tej instancji; najpierw musi ją odłączyć',
  'Only an owner of the organization can do that': 'To może zrobić tylko właściciel organizacji',
  'Only an owner of the organization or the administrator of this instance can read its audit log':
    'Dziennik zmian organizacji może czytać tylko jej właściciel albo administrator tej instancji',
  'That is not a kind of entry of the audit log': 'Nie ma takiego rodzaju wpisu w dzienniku zmian',
  'This organization is to be deleted: until then its data can only be read, and only an owner can take the deletion back':
    'Ta organizacja ma zostać usunięta: do tego czasu jej dane można tylko przeglądać, a usunięcie może wycofać tylko właściciel',
  'The administrator of this instance suspended this organization: its data can only be read':
    'Administrator tej instancji zawiesił tę organizację: jej dane można tylko przeglądać',
  'The first organization of this instance cannot be suspended': 'Pierwszej organizacji tej instancji nie można zawiesić',
  'A suspension needs a reason of 1 to 500 characters': 'Zawieszenie wymaga podania powodu, od 1 do 500 znaków',
  'The organization is suspended already': 'Ta organizacja jest już zawieszona',
  'The organization is not suspended': 'Ta organizacja nie jest zawieszona',
  'Organizations and accounts are looked up, suspended and restored in the browser, not with an API token':
    'Organizacje i konta przegląda się, zawiesza i przywraca w przeglądarce, nie tokenem API',
  'The administrator of this instance suspended this account': 'Administrator tej instancji zawiesił to konto',
  'The administrator of this instance suspended the account of whoever started this': 'Administrator tej instancji zawiesił konto osoby, która to uruchomiła',
  'The account of whoever started this has been deleted': 'Konto osoby, która to uruchomiła, zostało usunięte',
  'You cannot suspend your own account': 'Nie możesz zawiesić własnego konta',
  'An administrator of this instance is not suspended; take that role away first': 'Administratora tej instancji nie można zawiesić; najpierw odbierz mu tę rolę',
  'The account is suspended already': 'To konto jest już zawieszone',
  'The account is not suspended': 'To konto nie jest zawieszone',
  'This account is suspended: an administrator restores it in Settings → Organizations first':
    'To konto jest zawieszone: najpierw administrator musi je przywrócić w Ustawienia → Organizacje',
  // a deleted account (TEAM-184); the first is what it is called where the server names it
  'Deleted account': 'Usunięte konto',
  'An account with this address was deleted while it was suspended': 'Konto z tym adresem zostało usunięte, gdy było zawieszone',
  'The first organization of this instance is never deleted: make somebody else its owner first':
    'Pierwszej organizacji tej instancji nigdy się nie usuwa: najpierw uczyń kogoś innego jej właścicielem',
  'Other people are in this organization: make one of them its owner first, or delete the organization':
    'W tej organizacji są inne osoby: najpierw uczyń którąś z nich właścicielem albo usuń organizację',
  'This person can sign in: only they delete their account': 'Ta osoba może się zalogować: jej konto usuwa tylko ona sama',
  'What goes with the account has changed since you looked; read it again': 'Od Twojego ostatniego spojrzenia zmieniło się to, co zniknie razem z kontem; przeczytaj to jeszcze raz',
  'An account is deleted in the browser, signed in, not with an API token': 'Konto usuwa się w przeglądarce, po zalogowaniu, nie tokenem API',
  'The first organization of this instance cannot be deleted': 'Pierwszej organizacji tej instancji nie można usunąć',
  "Type the organization's name to delete it": 'Wpisz nazwę organizacji, aby ją usunąć',
  'The organization is to be deleted already': 'Ta organizacja już ma zostać usunięta',
  'The organization is not to be deleted': 'Ta organizacja nie ma zostać usunięta',
  'The deletion has started and can no longer be taken back': 'Usuwanie już się zaczęło i nie można go wycofać',
  'Changes in a project of this organization go to Jira; switch that off first': 'Zmiany w jednym z projektów tej organizacji trafiają do Jiry; najpierw to wyłącz',
  'A Jira import of this organization is running; wait until it is done or cancel it': 'Trwa import z Jiry do tej organizacji; poczekaj, aż się skończy, albo go anuluj',
  'An archive of this organization is being made; wait until it is ready': 'Archiwum tej organizacji właśnie powstaje; poczekaj, aż będzie gotowe',
  'the organization is to be deleted': 'organizacja ma zostać usunięta',
  'the organization is suspended': 'organizacja jest zawieszona',
  'Everybody is asked to reload the page from the browser, not with an API token': 'O odświeżenie strony prosi się wszystkich w przeglądarce, nie tokenem API',
  'Only the administrator of this instance can do that': 'To może zrobić tylko administrator tej instancji',
  'Only an owner of the organization can change roles': 'Role może zmieniać tylko właściciel organizacji',
  'This is the last owner of the organization': 'To ostatni właściciel organizacji',
  'This is the last administrator of this instance': 'To ostatni administrator tej instancji',
  'The last administrator of this instance belongs to this organization alone': 'Ostatni administrator tej instancji należy tylko do tej organizacji',
  'Too many attempts to join; try again in an hour': 'Zbyt wiele prób dołączenia; spróbuj ponownie za godzinę',
  'Requests to join are made in the browser, signed in, not with an API token': 'Prośby o dołączenie wysyła się w przeglądarce, po zalogowaniu, nie tokenem API',
  'You have 5 requests to join waiting already; withdraw one first': 'Masz już 5 oczekujących próśb o dołączenie; najpierw wycofaj którąś',
  'The role is either owner or member': 'Rola to właściciel albo członek',
  'The organization needs a name of 1 to 80 characters': 'Organizacja potrzebuje nazwy od 1 do 80 znaków',
  'An API token acts in its own organization; only a browser session switches': 'Token API działa w swojej organizacji; organizację przełącza tylko sesja w przeglądarce',
  'This page shows another organization than the one you are in now; reload it': 'Ta strona pokazuje inną organizację niż ta, w której teraz jesteś; odśwież ją',

  // ---- acting on a pull request from team-hub ----
  'The pull request got new commits since the page was loaded; look at them first':
    'Pull request dostał nowe commity, odkąd strona została wczytana; najpierw je obejrzyj',
  'GitHub does not let team-hub merge in this repository; the GitHub App needs write access':
    'GitHub nie pozwala team-hub scalać w tym repozytorium; aplikacja GitHub potrzebuje prawa zapisu',
  'Only an open pull request can be merged': 'Scalić można tylko otwarty pull request',
  // ---- comments and reviews sent from team-hub as the person's own ----
  'GitHub did not confirm it took this, but it may have; look at the conversation before sending it again':
    'GitHub nie potwierdził, że to przyjął, ale mógł to zrobić; zanim wyślesz ponownie, sprawdź rozmowę',
  'Link your GitHub account in Settings → Profile first: comments and reviews from here are sent as you on GitHub, never as the app':
    'Najpierw połącz konto GitHub w Ustawienia → Profil: komentarze i recenzje stąd idą na GitHubie jako Ty, nigdy jako aplikacja',
  'Only an open pull request can be approved or have changes requested': 'Zatwierdzić albo poprosić o zmiany można tylko w otwartym pull requeście',
  'You cannot approve your own pull request': 'Nie możesz zatwierdzić własnego pull requesta',
  'You cannot request changes on your own pull request': 'Nie możesz poprosić o zmiany we własnym pull requeście',
  'A comment needs some text': 'Komentarz potrzebuje treści',
  'A request for changes needs a few words on what to change': 'Prośba o zmiany potrzebuje kilku słów o tym, co zmienić',
  'A review that neither approves nor asks for changes needs some text': 'Recenzja, która ani nie zatwierdza, ani nie prosi o zmiany, potrzebuje treści',
  'A comment or a review can be at most 65536 characters long': 'Komentarz albo recenzja może mieć najwyżej 65536 znaków',
  // why a merged pull request's branch was kept (GithubMerged.branchError)
  'The branch is in a fork, which team-hub does not touch': 'Gałąź jest w forku, którego team-hub nie rusza',
  'The default branch is never deleted': 'Domyślna gałąź nigdy nie jest usuwana',
  'GitHub did not say where the branch lives, so it was kept': 'GitHub nie powiedział, gdzie jest gałąź, więc została',
  'A merged pull request cannot be closed or reopened': 'Scalonego pull requesta nie da się zamknąć ani otworzyć ponownie',
  // ---- agents: runs on a project, searches ----
  'This run works on its project, not on an issue': 'Ten run dotyczy projektu, a nie zgłoszenia',
  "The server carries out a project's run; it takes no repository and no runner": 'Run projektu wykonuje serwer; nie przyjmuje repozytorium ani runnera',
  "The server carries out a project's run; it takes no engine and no provider": 'Run projektu wykonuje serwer; nie przyjmuje silnika ani dostawcy',
  'The server has no key for the model, so nothing would carry this run out': 'Serwer nie ma klucza do modelu, więc nikt nie wykonałby tego runu',
  "The server has spent this month's budget for the model": 'Serwer wyczerpał miesięczny budżet na model',
  "The server does not take this kind of run; an administrator can turn it on in the agents' settings":
    'Serwer nie przyjmuje runów tego rodzaju; administrator może je włączyć w ustawieniach agentów',
  'Describe what is wanted': 'Opisz, czego potrzebujesz',
  "The epic's summary": 'tytuł epiku',
  "An issue's summary": 'tytuł zadania',
  'Give either a new epic or parentKey, the key of an existing one, not both': 'Podaj nowy epik albo parentKey, klucz istniejącego, ale nie oba',
  'This run has already made its issues': 'Ten run już utworzył swoje zadania',
  'The project has no type of epic': 'Projekt nie ma typu epiku',
  'New issues from a description are proposed only by a run that has no issue yet': 'Nowe zadania z opisu proponuje tylko run, który nie ma jeszcze zadania',
  'A run without an issue can only propose new issues': 'Run bez zadania może proponować tylko nowe zadania',
  'Name the issues in items': 'Wymień zadania w items',
  'Found existing issues': 'Znaleziono istniejące zadania',
  'Reading the project': 'Czytanie projektu',
  'This is the last step; nothing more is read': 'To ostatni krok; nic więcej nie zostanie odczytane',
  'The agent ran out of steps before it proposed anything': 'Agentowi skończyły się kroki, zanim cokolwiek zaproponował',
  'Issues from a description': 'Zadania z opisu',
  'Say what to look for in text': 'Podaj w polu text, czego szukać',

  // ---- modules, as Settings lists them ----
  'AI agents (MCP)': 'Agenci AI (MCP)',
  'Lets coding agents such as Claude Code read and update issues through the Model Context Protocol.':
    'Pozwala agentom programistycznym, takim jak Claude Code, czytać i zmieniać zadania przez Model Context Protocol.',
  'Confluence import': 'Import z Confluence',
  'Imports Confluence spaces into the knowledge base and keeps the copy up to date.': 'Importuje przestrzenie Confluence do bazy wiedzy i utrzymuje kopię na bieżąco.',
  'Tests (e2e)': 'Testy (e2e)',
  'Runs of the e2e testing framework, each test linked to the issues it verifies: results on issues, cards and a project page.':
    'Przebiegi frameworka testów e2e, w których każdy test jest powiązany z zadaniami, które sprawdza: wyniki przy zadaniach, na kartach i na stronie projektu.',
  GitHub: 'GitHub',
  'Pull requests, branches and commits on issues; workflow rules driven by code; drift between status and code.':
    'Pull requesty, gałęzie i commity przy zadaniach; reguły workflow sterowane kodem; rozbieżności między statusem a kodem.',
  GitLab: 'GitLab',
  "Merge requests, branches and commits from GitLab, linked to issues and shown next to GitHub's.":
    'Merge requesty, gałęzie i commity z GitLaba, połączone z zadaniami i pokazywane obok tych z GitHuba.',
  'Jira import': 'Import z Jiry',
  'Brings projects over from Jira with their issue keys, history, comments, sprints and versions.': 'Przenosi projekty z Jiry razem z kluczami zadań, historią, komentarzami, sprintami i wersjami.',
  Reports: 'Raporty',
  'Burndown, velocity, cumulative flow, cycle time and workload, computed from the issue history.':
    'Wykres spalania, prędkość, przepływ skumulowany, czas realizacji i obciążenie, liczone z historii zadań.',
  Timeline: 'Oś czasu',
  "A project's epics as bars on a time axis, from start date to due date, with sprints and releases behind them.":
    'Epiki projektu jako paski na osi czasu, od daty rozpoczęcia do terminu, na tle sprintów i wydań.',
  Automation: 'Automatyzacja',
  'Rules that change an issue by themselves when it is created, moves, changes or gets a comment.':
    'Reguły, które same zmieniają zadanie, gdy powstanie, zmieni status, zmieni się w nim jakieś pole albo ktoś je skomentuje.',
  'Custom fields': 'Pola własne',
  'Fields a project defines for its issues: text, numbers, dates and lists of options, also in searches.':
    'Pola, które projekt definiuje dla swoich zadań: teksty, liczby, daty i listy opcji, także w wyszukiwaniu.',
  'Knowledge base': 'Baza wiedzy',
  'Spaces of Markdown pages with history and search, linked to the issues they describe.': 'Przestrzenie stron w Markdownie, z historią i wyszukiwaniem, powiązane z zadaniami, które opisują.',

  // ---- things by name, as they appear in "{what} not found" and similar ----
  Project: 'projekt',
  Key: 'klucz',
  project: 'projekt',
  Module: 'moduł',
  Issue: 'zadanie',
  Attachment: 'załącznik',
  Export: 'archiwum',
  Comment: 'komentarz',
  Link: 'powiązanie',
  'Work log': 'wpis czasu pracy',
  Filter: 'filtr',
  Rule: 'reguła',
  Status: 'status',
  status: 'status',
  'A status': 'status',
  'Issue type': 'typ zadania',
  'issue type': 'typ zadania',
  'An issue type': 'typ zadania',
  Component: 'komponent',
  'A component': 'komponent',
  Sprint: 'sprint',
  sprint: 'sprint',
  User: 'użytkownik',
  Invitation: 'zaproszenie',
  Organization: 'organizacja',
  Account: 'konto',
  'Join request': 'prośba o dołączenie',
  Token: 'token',
  Version: 'wersja',
  version: 'wersja',
  Field: 'pole',
  'A field': 'pole',
  'An option': 'opcja',
  Someone: 'Ktoś',
  Domain: 'domena',

  // ---- access and accounts ----
  'Sign in to continue': 'Zaloguj się, aby kontynuować',
  'This request to connect has expired or was declined; start again in the app': 'Ta prośba o połączenie wygasła albo została odrzucona; zacznij od nowa w aplikacji',
  'The app needs a name of 1 to 80 characters': 'Aplikacja musi mieć nazwę o długości od 1 do 80 znaków',
  'Too many apps are waiting to be connected; try again in a few minutes': 'Zbyt wiele aplikacji czeka na połączenie; spróbuj ponownie za kilka minut',
  'An app is connected in the browser, signed in, not with an API token': 'Aplikację łączy się w przeglądarce, po zalogowaniu, a nie tokenem API',
  // Apps connected through OAuth (TEAM-83).
  'An app is connected in the browser, signed in, not with a token': 'Aplikację łączy się w przeglądarce, po zalogowaniu, a nie tokenem',
  'This request to connect has expired or was answered already; start again in the app': 'Ta prośba o połączenie wygasła albo już na nią odpowiedziano; zacznij od nowa w aplikacji',
  'The access token is wrong, expired or revoked': 'Token dostępu jest błędny, wygasł albo został odwołany',
  App: 'aplikacja',
  'Somebody else has connected this app already': 'Tę aplikację połączył już ktoś inny',
  'This is not the app that asked to be connected': 'To nie ta aplikacja prosiła o połączenie',
  'This person can sign in already': 'Ta osoba może się już zalogować',
  'You signed in through your organization, and that lets you into it alone. To do this, sign in with a password; if you have none, “Forgot your password?” sets one':
    'Zalogowano Cię przez Twoją organizację, a to daje dostęp tylko do niej. Żeby to zrobić, zaloguj się hasłem; jeśli go nie masz, ustawisz je przez „Nie pamiętasz hasła?”',
  'You signed in through your organization, and a shared runner does not get your own model key that way; sign in with a password, or use your own computer':
    'Zalogowano Cię przez Twoją organizację, a wtedy wspólny runner nie dostaje Twojego własnego klucza modelu; zaloguj się hasłem albo użyj własnego komputera',
  'This organization lets you in only with a company account, and a shared runner does not get your own model key that way, as it serves your other organizations too; use your own computer':
    'Do tej organizacji wejdziesz tylko kontem firmowym, a wtedy wspólny runner nie dostaje Twojego własnego klucza modelu, bo służy on też Twoim innym organizacjom; użyj własnego komputera',
  'This is the same in all your organizations, and each of them lets you in only with a company account. You can change it once an owner of one of them lets its members\' passwords in again':
    'To ustawienie jest wspólne dla wszystkich Twoich organizacji, a do każdej z nich wejdziesz tylko kontem firmowym. Zmienisz je, gdy właściciel którejś z nich znowu pozwoli członkom logować się hasłem',
  'Your company account is the only way into this organization. You can change it while an owner lets members\' passwords in':
    'Konto firmowe to jedyny sposób wejścia do tej organizacji. Zmienisz je wtedy, gdy właściciel pozwoli członkom logować się hasłem',
  'No message can reach that address; type the one this person reads': 'Pod ten adres nic nie dojdzie; wpisz ten, który ta osoba czyta',
  'This invitation does not work any more; ask for a new one': 'To zaproszenie już nie działa; poproś o nowe',
  'Invitations are answered in the browser, signed in, not with an API token': 'Na zaproszenia odpowiada się w przeglądarce, po zalogowaniu, a nie tokenem API',
  'This person has signed in before, so the invitation can only go to the address of their account':
    'Ta osoba logowała się już na to konto, więc zaproszenie może pójść tylko na adres tego konta',
  'Only somebody who can sign in gets a link to set a new password; invite the others':
    'Link do nowego hasła dostaje tylko ktoś, kto może się zalogować; pozostałych zaproś',
  "No message can reach this person's address; they can change their password themselves":
    'Pod adres tej osoby nic nie dojdzie; może zmienić hasło sama',
  'The sender has to be an address, or a name with an address: TeamHub <hello@example.com>': 'Nadawcą musi być adres albo nazwa z adresem: TeamHub <hello@example.com>',
  'Sending e-mail is not set up; an administrator can do that in Settings → E-mail': 'Wysyłanie e-maili nie jest skonfigurowane; administrator może to zrobić w Ustawienia → E-mail',
  // The administrator's message to accounts (TEAM-200): why it is refused.
  'Choose the organization whose owners get the message': 'Wybierz organizację, której właściciele dostaną wiadomość',
  'A message needs a subject of 1 to 200 characters in both languages': 'Wiadomość musi mieć temat w obu językach, od 1 do 200 znaków',
  'A message needs a text of 1 to 50,000 characters in both languages': 'Wiadomość musi mieć treść w obu językach, od 1 do 50 000 znaków',
  'A message needs a key of 1 to 100 characters': 'Wiadomość musi mieć klucz, od 1 do 100 znaków',
  Message: 'wiadomość',
  'Nobody would get this message': 'Nikt nie dostałby tej wiadomości',
  'This message was sent already, with other words or to others; open the form again to send another one':
    'Ta wiadomość została już wysłana, z inną treścią albo do kogo innego; żeby wysłać następną, otwórz formularz od nowa',
  // Mail through an SMTP server (TEAM-182): what is not stored, and why mail stands still.
  'The mail server has to be a name or an IP address alone, without a port or a path: smtp.example.com':
    'Serwerem poczty musi być sama nazwa albo sam adres IP, bez portu i bez ścieżki: smtp.example.com',
  "The mail server's port has to be a number from 1 to 65535": 'Port serwera poczty musi być liczbą od 1 do 65535',
  'The user name and the password cannot have line breaks or other control characters':
    'Nazwa użytkownika i hasło nie mogą zawierać znaków końca wiersza ani innych znaków sterujących',
  'A password is never sent without encryption; choose STARTTLS or TLS, or leave the user name empty':
    'Hasło nigdy nie jest wysyłane bez szyfrowania; wybierz STARTTLS albo TLS lub zostaw nazwę użytkownika pustą',
  'Enter the user name the password is for': 'Podaj nazwę użytkownika, do której należy to hasło',
  'Enter the password for this user name': 'Podaj hasło do tej nazwy użytkownika',
  'The settings point to another mail server or user; enter the password for it':
    'Ustawienia wskazują inny serwer poczty albo innego użytkownika; podaj hasło do niego',
  'The mail server of this instance did not take the message; its administrator sees why in Settings → E-mail':
    'Serwer poczty tej instancji nie przyjął wiadomości; jej administrator widzi powód w Ustawienia → E-mail',
  'The sender is not written as an address an SMTP server takes': 'Nadawca nie jest zapisany jako adres, który przyjmie serwer SMTP',
  'The recipient is not written as an address an SMTP server takes': 'Odbiorca nie jest zapisany jako adres, który przyjmie serwer SMTP',
  'The mail server does not offer to encrypt the connection (STARTTLS), so nothing was sent to it':
    'Serwer poczty nie oferuje szyfrowania połączenia (STARTTLS), więc nic do niego nie wysłano',
  'The mail server offers no sign-in with a user name and a password': 'Serwer poczty nie oferuje logowania nazwą użytkownika i hasłem',
  'The mail server did not answer in time': 'Serwer poczty nie odpowiedział na czas',
  'The mail server closed the connection without an answer': 'Serwer poczty zamknął połączenie bez odpowiedzi',
  'the name leads to no address': 'nazwa nie prowadzi do żadnego adresu',
  'the name lookup took too long': 'wyszukanie nazwy trwało zbyt długo',
  'The language has to be pl or en': 'Język musi być pl albo en',
  'That is not a webhook signing secret: Resend shows one starting with whsec_': 'To nie jest sekret podpisu webhooka: Resend pokazuje taki, który zaczyna się od whsec_',
  'The event is not signed with the webhook secret set in Settings → E-mail': 'Zdarzenie nie jest podpisane sekretem webhooka ustawionym w Ustawienia → E-mail',
  'The event is not JSON': 'Zdarzenie nie jest w formacie JSON',
  'Wrong e-mail or password': 'Nieprawidłowy e-mail lub hasło',
  'Too many attempts; try again in a few minutes': 'Zbyt wiele prób; spróbuj ponownie za kilka minut',
  'Too many accounts were created from here; try again in an hour': 'Z tego adresu założono już zbyt wiele kont; spróbuj ponownie za godzinę',
  'This instance does not take new accounts; ask an administrator for an invitation': 'Ta instancja nie przyjmuje nowych kont; poproś administratora o zaproszenie',
  'Accept the terms to create an account': 'Zaakceptuj regulamin, aby założyć konto',
  'Missing or stale CSRF token; reload the page': 'Brak tokenu CSRF albo token jest nieaktualny; odśwież stronę',
  'The setup token is not right': 'Token instalacyjny jest nieprawidłowy',
  'This instance is already set up': 'Ta instancja jest już skonfigurowana',
  'This instance is not set up yet': 'Ta instancja nie jest jeszcze skonfigurowana',
  'The example data comes in English (en) or Polish (pl)': 'Przykładowe dane są dostępne po angielsku (en) albo po polsku (pl)',
  'You can only view this project': 'Ten projekt możesz tylko przeglądać',
  'Only an issue that is no epic and no subtask can be moved between the board and the backlog':
    'Między tablicą a backlogiem można przenosić tylko zadania, które nie są epikami ani podzadaniami',
  'The board shows no status like the one this issue is in': 'Tablica nie pokazuje żadnego statusu podobnego do statusu tego zadania',
  'The board of this project has no backlog of its own': 'Tablica tego projektu nie ma własnego backlogu',
  'Only a project administrator can do that': 'To może zrobić tylko administrator projektu',
  'You are not a member of any organization': 'Nie należysz do żadnej organizacji',
  'This session acts in no organization; sign in to one, found one or ask to join one':
    'Ta sesja nie działa w żadnej organizacji; zaloguj się do jednej, załóż własną albo poproś o dołączenie do istniejącej',
  'Too many organizations were founded from here; try again tomorrow': 'Z tego adresu założono już zbyt wiele organizacji; spróbuj ponownie jutro',
  'Too many links were sent; try again in an hour': 'Wysłano już zbyt wiele linków; spróbuj ponownie za godzinę',
  'This instance sends no e-mail; ask whoever runs the server for a link to set a new password':
    'Ta instancja nie wysyła e-maili; poproś osobę, która zarządza serwerem, o link do ustawienia nowego hasła',
  'Too many invitations were sent; try again tomorrow': 'Wysłano już zbyt wiele zaproszeń; spróbuj ponownie jutro',
  'Confirm your e-mail address first: open the link mailed to it': 'Najpierw potwierdź adres e-mail: otwórz wysłany na niego link',
  'The e-mail address was changed too often; try again in an hour': 'Adres e-mail był zmieniany zbyt często; spróbuj ponownie za godzinę',
  'In this organization people set their own password: leave it empty, and the invitation mailed to them sets it':
    'W tej organizacji każdy ustawia sobie hasło sam: zostaw pole puste, a hasło ustawi przez zaproszenie wysłane mailem',
  'No message can reach your address; change it in your profile first': 'Pod Twój adres nic nie dojdzie; najpierw zmień go w profilu',
  'This link does not work any more; ask for a new one': 'Ten link już nie działa; poproś o nowy',
  'This instance does not take new organizations; ask an administrator for an invitation': 'Ta instancja nie przyjmuje nowych organizacji; poproś administratora o zaproszenie',
  'Organizations are founded in the browser, signed in, not with an API token': 'Organizację zakłada się w przeglądarce, po zalogowaniu, a nie tokenem API',
  'You have founded an organization already; an account founds one': 'Masz już założoną organizację; jedno konto zakłada jedną',
  'You can only change your own account': 'Możesz zmieniać tylko własne konto',
  "Only its owner can change an account's e-mail address or password; send a link to set a password instead":
    'Adres e-mail i hasło konta zmienia tylko jego właściciel; zamiast tego wyślij link do ustawienia hasła',
  'The password needs at least 8 characters': 'Hasło musi mieć co najmniej 8 znaków',
  'The current password is not right': 'Obecne hasło jest nieprawidłowe',
  'That does not look like an e-mail address': 'To nie wygląda na adres e-mail',
  'A name of 1 to 80 characters is required': 'Podaj imię i nazwisko (od 1 do 80 znaków)',
  'Somebody already uses that e-mail address': 'Ktoś już używa tego adresu e-mail',
  'Give the token a name': 'Nadaj tokenowi nazwę',
  'That would duplicate or orphan existing data': 'Ta zmiana powieliłaby istniejące dane albo zostawiła je bez powiązania',

  // ---- issues ----
  'An issue needs a summary': 'Zadanie musi mieć tytuł',
  'Priority goes from 1 (highest) to 5 (lowest)': 'Priorytet to liczba od 1 (najwyższy) do 5 (najniższy)',
  'Story points go from 0 to 1000': 'Punkty mogą mieć wartość od 0 do 1000',
  'That person does not exist or is no longer active': 'Ta osoba nie istnieje albo jej konto nie jest już aktywne',
  'That issue type does not belong to this project': 'Ten typ zadania nie należy do tego projektu',
  'That status does not belong to this project': 'Ten status nie należy do tego projektu',
  'That sprint does not belong to this project': 'Ten sprint nie należy do tego projektu',
  'That version does not belong to this project': 'Ta wersja nie należy do tego projektu',
  'That component does not belong to this project': 'Ten komponent nie należy do tego projektu',
  'The project has no issue type for this': 'Projekt nie ma odpowiedniego typu zadania',
  'A completed sprint cannot take new issues': 'Do zakończonego sprintu nie można dodawać zadań',
  'A subtask needs a parent issue': 'Podzadanie musi mieć zadanie nadrzędne',
  'The parent must be in the same project': 'Zadanie nadrzędne musi być w tym samym projekcie',
  'An issue cannot be its own parent': 'Zadanie nie może być nadrzędne wobec samego siebie',
  'An epic cannot have a parent': 'Epik nie może mieć zadania nadrzędnego',
  'Only an epic can be the parent of this issue': 'Zadaniem nadrzędnym tego zadania może być tylko epik',
  'A subtask belongs under a story, task or bug': 'Podzadanie musi należeć do historyjki, zadania albo błędu',
  'That parent does not fit: epics hold stories, tasks and bugs, and those hold subtasks':
    'To zadanie nadrzędne nie pasuje: epiki zawierają historyjki, zadania i błędy, a te zawierają podzadania',
  'An issue with subtasks cannot become a subtask': 'Zadanie, które ma podzadania, nie może stać się podzadaniem',
  'An issue number goes from 1 to 9999999': 'Numer zadania to liczba od 1 do 9999999',
  'An issue cannot be linked to itself': 'Zadania nie można powiązać z nim samym',
  'These issues are already linked that way': 'Te zadania są już tak powiązane',
  'The comment is empty': 'Komentarz jest pusty',
  'You can only change your own comments': 'Możesz zmieniać tylko własne komentarze',
  'The file is empty': 'Plik jest pusty',
  'Attachments can be at most 25 MB': 'Załącznik może mieć najwyżej 25 MB',
  // ---- storage quota and the free disk kept for the database (TEAM-63) ----
  "This organization's files have used up its storage quota. Delete files it no longer needs, or ask the instance's operator for more room":
    'Pliki tej organizacji wyczerpały jej limit miejsca. Usuń pliki, których już nie potrzebuje, albo poproś operatora instancji o więcej miejsca',
  "The server is short of disk space, so it takes no files for now. Ask the instance's operator to free some":
    'Na serwerze kończy się miejsce na dysku, więc na razie nie przyjmuje plików. Poproś operatora instancji o zwolnienie miejsca',
  "A quota is a number of bytes from 0 to 1 PB, or none for the instance's default":
    'Limit to liczba bajtów od 0 do 1 PB albo brak, czyli domyślny limit instancji',
  // the parts of "{what} is a number of bytes from 0 to 1 PB", for the limits of a project's files
  "A project's quota": 'Limit projektu',
  'The limit per file': 'Limit na plik',
  'The limit per run': 'Limit na przebieg',
  // ---- the archive of an organization's data (TEAM-63) ----
  'An archive of this organization is being made already; wait until it is ready': 'Archiwum tej organizacji już powstaje; poczekaj, aż będzie gotowe',
  'This archive has expired; ask for a new one': 'To archiwum wygasło; utwórz nowe',
  'Time spent looks like "1h 30m"': 'Przepracowany czas zapisuje się na przykład tak: „1h 30m”',
  'Time spent looks like "1h 30m", "45m" or "2d"': 'Przepracowany czas zapisuje się na przykład tak: „1h 30m”, „45m” albo „2d”',
  'Time spent must be at least a minute': 'Przepracowany czas to co najmniej minuta',
  'Time spent must be between a minute and a month': 'Przepracowany czas musi mieścić się między minutą a miesiącem',
  'You can only remove your own work logs': 'Możesz usuwać tylko własne wpisy czasu pracy',

  // ---- projects, sprints, versions, filters ----
  'A project key is 2 to 10 letters and digits, starting with a letter': 'Klucz projektu to od 2 do 10 liter i cyfr, zaczyna się od litery',
  'The project needs a name': 'Projekt musi mieć nazwę',
  'There is no such project template': 'Nie ma takiego szablonu projektu',
  'A project needs at least one status': 'Projekt musi mieć co najmniej jeden status',
  'Choose a status for the issues that are in this one': 'Wybierz status dla zadań, które mają teraz ten status',
  'Choose a type for the issues that have this one': 'Wybierz typ dla zadań, które mają teraz ten typ',
  'The sprint needs a name': 'Sprint musi mieć nazwę',
  'Only a sprint that has not started can be started': 'Rozpocząć można tylko sprint, który jeszcze się nie zaczął',
  'The sprint cannot end before it starts': 'Sprint nie może kończyć się przed swoim początkiem',
  'Only a running sprint can be completed': 'Zakończyć można tylko trwający sprint',
  'Unfinished issues can only move to an open sprint of the same project': 'Nieukończone zadania można przenieść tylko do niezakończonego sprintu tego samego projektu',
  "A completed sprint is part of the project's history and cannot be deleted": 'Zakończony sprint jest częścią historii projektu i nie można go usunąć',
  'The version needs a name': 'Wersja musi mieć nazwę',
  'Unfinished issues can only move to an unreleased version of the same project': 'Nieukończone zadania można przenieść tylko do niewydanej wersji tego samego projektu',
  'The filter needs a name': 'Filtr musi mieć nazwę',

  // ---- the query language ----
  'Unterminated quoted text': 'Niezamknięty cudzysłów',
  'Unexpected "!"': 'Nieoczekiwany znak „!”',
  'Expected ")"': 'Oczekiwano „)”',
  'Expected AND, OR or ORDER BY': 'Oczekiwano AND, OR albo ORDER BY',
  'Expected a field to order by': 'Oczekiwano pola, według którego sortować',
  'Expected a field name': 'Oczekiwano nazwy pola',
  'Expected EMPTY after IS': 'Po IS oczekiwano EMPTY',
  'Expected a value': 'Oczekiwano wartości',
  'Category is one of: todo, "in progress", done': 'Kategoria to jedna z wartości: todo, "in progress", done',
  'Priority is one of: Highest, High, Medium, Low, Lowest': 'Priorytet to jedna z wartości: Highest, High, Medium, Low, Lowest',
  'Points are compared with a number': 'Punkty porównuje się z liczbą',

  // ---- AI agents: errors ----
  Proposal: 'propozycja',
  Provider: 'dostawca modelu',
  Changes: 'zmiany',
  'A commit is named by its hexadecimal id': 'Commit podaje się jego szesnastkowym identyfikatorem',
  'Nobody is at this runner; its pushes and pull requests are decided on the web':
    'Przy tym runnerze nikogo nie ma; o jego wypchnięciach i pull requestach decyduje się na stronie',
  'Only a push or a pull request approved on the web is reported this way': 'W ten sposób zgłasza się tylko wypchnięcie albo pull request zatwierdzone na stronie',
  'This proposal is not waiting to be carried out': 'Ta propozycja nie czeka na wykonanie',
  'Say what came of it, or why it could not be done': 'Podaj wynik albo powód, dla którego się nie udało',
  'The changes are too large to show; send a shorter diff and say it was cut': 'Zmiany są za duże, żeby je pokazać; wyślij krótszy diff i zaznacz, że został skrócony',
  // Both an agent's run („zlecenie”) and a test run („przebieg”) are a "Run" to the server.
  Run: 'zlecenie albo przebieg testów',
  person: 'osoba',
  priority: 'priorytet',
  model: 'model',
  repository: 'repozytorium',
  'branch name': 'nazwa gałęzi',
  'pull request address': 'adres pull requesta',
  'runner name': 'nazwa runnera',
  'The comment': 'komentarz',
  'The summary': 'tytuł',
  "A subtask's summary": 'tytuł podzadania',
  'The title of the pull request': 'tytuł pull requesta',
  'there are none': 'brak dozwolonych wartości',
  'no details': 'brak szczegółów',
  'The person who asked for this run is no longer active': 'Konto osoby, która zleciła tę pracę, nie jest już aktywne',
  'This run was asked for by somebody signed in through an identity provider that is no longer in use; start it again':
    'Tę pracę zlecił ktoś zalogowany przez dostawcę tożsamości, który nie jest już używany; zleć ją ponownie',
  'The keys you saved while signed in through another organization were removed when you joined this one; save them again in Settings → My keys':
    'Klucze zapisane po zalogowaniu przez inną organizację zostały usunięte przy dołączeniu do tej; zapisz je ponownie w Ustawienia → Moje klucze',
  'The GitHub account you linked while signed in through another organization was unlinked when you joined this one; link it again in Settings → Profile':
    'Konto GitHub połączone po zalogowaniu przez inną organizację zostało odłączone przy dołączeniu do tej; połącz je ponownie w Ustawienia → Profil',
  'The proposal changes no field (it may set summary, description, priority, labels, points, assignee, dueDate)':
    'Propozycja nie zmienia żadnego pola (może ustawić: summary, description, priority, labels, points, assignee, dueDate)',
  'This proposal has already been decided': 'Decyzja w sprawie tej propozycji już zapadła',
  'This proposal is being decided by someone else': 'Ktoś inny właśnie rozstrzyga tę propozycję',
  'Issues are already proposed in this run; name an overlap in possibleDuplicates instead':
    'W tym przebiegu zadania są już zaproponowane; częściowe pokrycie podaj w possibleDuplicates',
  'You reported that existing issues cover this request; propose nothing for the same work':
    'Zgłoszono, że istniejące zadania pokrywają tę prośbę; nie proponuj nic dla tej samej pracy',
  "This is decided in the runner's app, where the changes can be looked at first": 'Decyzja zapada w aplikacji runnera, gdzie można najpierw obejrzeć zmiany',
  'A person decides this proposal here; a runner cannot settle it': 'O tej propozycji decyduje tutaj człowiek; runner nie może jej rozstrzygnąć',
  'Only a runner that has the code can propose a push or a pull request': 'Wypchnięcie gałęzi albo pull request może zaproponować tylko runner, który ma kod',
  'That is not a branch name': 'To nie jest nazwa gałęzi',
  'The note is too long': 'Notatka jest za długa',
  'The description of the pull request is too long': 'Opis pull requesta jest za długi',
  'The result is too long': 'Wynik jest za długi',
  'The run was cancelled': 'Zlecenie zostało anulowane',
  'Applied at once: the project trusts this kind of proposal': 'Zastosowano od razu: projekt ufa propozycjom tego rodzaju',
  'A run ends as "succeeded" or "failed"': 'Zlecenie kończy się stanem "succeeded" albo "failed"',
  'That runner has not announced itself yet; send a heartbeat first': 'Ten runner jeszcze się nie zgłosił; najpierw wyślij heartbeat',
  'That is not a run state': 'To nie jest stan zlecenia',
  'The answer is empty': 'Odpowiedź jest pusta',
  'The run has already ended': 'Zlecenie już się zakończyło',
  'The run has already ended; only its branch and pull request can still be recorded': 'Zlecenie już się zakończyło; można jeszcze zapisać tylko jego gałąź i pull request',
  'Only the runner that claimed this run may write to it': 'Do tego zlecenia może pisać tylko runner, który je podjął',
  'The run waits for an answer to its question; give it as the answer': 'Zlecenie czeka na odpowiedź na swoje pytanie; prześlij ją jako odpowiedź',
  'Answers come from people': 'Odpowiedzi pochodzą od ludzi',
  'An event needs a text of reasonable length': 'Zdarzenie musi mieć tekst o rozsądnej długości',
  'The pull request address must start with https://': 'Adres pull requesta musi zaczynać się od https://',
  'Tokens and cost cannot be negative': 'Liczba tokenów i koszt nie mogą być ujemne',
  'A runner cannot put a run back in the queue': 'Runner nie może odesłać zlecenia z powrotem do kolejki',
  'A runner id is 1 to 100 characters without spaces': 'Identyfikator runnera to od 1 do 100 znaków bez spacji',
  "That runner id belongs to somebody else's runner": 'Ten identyfikator należy do runnera innej osoby',
  // what a shared runner signs in with (TEAM-221): a credential is "token runnera", as in `pl.ts`
  'Runner credential': 'Token runnera',
  'Runner credentials are managed in the browser, signed in, not with an API token': 'Tokenami runnerów zarządza się w przeglądarce, po zalogowaniu, nie tokenem API',
  "Only the administrator of this instance decides whether a runner's credential takes agent runs: people's own model keys reach that runner":
    'Tylko administrator tej instancji decyduje, czy token runnera pozwala na zadania agentów: do takiego runnera trafiają klucze modelu poszczególnych osób',
  "This runner's credential is for test jobs only; the administrator of this instance decides whether it takes agent runs":
    'Token tego runnera pozwala tylko na zadania testów; o zadaniach agentów decyduje administrator tej instancji',
  'This run is not one this runner carries out': 'Tego zlecenia nie wykonuje ten runner',
  'This run is not one this runner carried out': 'Tego zlecenia nie wykonał ten runner',
  'A runner that signs in with a credential of its own is a shared one': 'Runner, który loguje się własnym tokenem, jest runnerem wspólnym',
  "A runner's credential only reads here": 'Tokenem runnera można tu tylko czytać',
  'A runner sends the report of a job it holds: name the job with ?job=': 'Runner wysyła raport z zadania, które wykonuje: podaj to zadanie w ?job=',
  "A runner opens a pull request only for a run it holds, in the run's repository: name the run with \"runId\"":
    'Runner otwiera pull request tylko dla zlecenia, które wykonuje, w repozytorium tego zlecenia: podaj zlecenie w „runId”',
  'Only a runner that signs in with a credential of its own asks this': 'Pyta o to tylko runner, który loguje się własnym tokenem',
  "No GitHub token can be given for this run: its runner is somebody's computer, which uses their own git sign-in":
    'Dla tego uruchomienia nie można wydać tokenu GitHuba: jego runner to czyjś komputer, który korzysta z własnego logowania do gita',
  'This run is on your own runner, which works on GitHub as you, but your GitHub account is not linked; link it in Settings → Profile, then start the run again':
    'To uruchomienie jest na Twoim runnerze, który działa w GitHubie jako Ty, ale Twoje konto GitHub nie jest połączone; połącz je w Ustawienia → Profil i uruchom ponownie',
  "This run names no repository, and only the requester's own runner works without one; nothing can be given to this runner for git":
    'To uruchomienie nie wskazuje repozytorium, a bez niego działa tylko własny runner zlecającego; temu runnerowi nie można wydać dostępu do gita',
  'This test job is on your own runner, which works on GitHub as you, but your GitHub account is not linked; link it in Settings → Profile, then run the tests again':
    'Ten test jest na Twoim runnerze, który działa w GitHubie jako Ty, ale Twoje konto GitHub nie jest połączone; połącz je w Ustawienia → Profil i uruchom testy ponownie',
  'not a revoked authorization': 'to nie jest cofnięcie autoryzacji',
  'the GitHub account was unlinked': 'konto GitHub zostało odłączone',
  'nobody linked this GitHub account': 'nikt nie połączył tego konta GitHub',
  'Give either runnerId (the caller is the runner) or onRunner (send it to one), not both': 'Podaj runnerId (wywołujący jest runnerem) albo onRunner (wyślij do wskazanego), nie oba naraz',
  'That runner has not connected to this server': 'Ten runner nie połączył się jeszcze z tym serwerem',
  "That runner is somebody's computer; only its owner sends work to it by name": 'Ten runner to czyjś komputer; pracę może do niego wysłać tylko właściciel',
  'That runner does not take runs of this kind': 'Ten runner nie przyjmuje zadań tego rodzaju',
  'That runner works only in a repository the run names, and this project does not have exactly one connected: choose the repository':
    'Ten runner pracuje tylko w repozytorium podanym w zadaniu, a do tego projektu nie jest podłączone dokładnie jedno: wybierz repozytorium',
  'That runner does not work for this project': 'Ten runner nie pracuje dla tego projektu',
  "That runner is from an older desktop app or runner: it cannot find a branch's suites. Update it, or leave the job to any runner that fits":
    'Ten runner to starsza aplikacja desktopowa albo runner: nie umie znaleźć zestawów testów na gałęzi. Zaktualizuj go albo zostaw zadanie dowolnemu pasującemu runnerowi',
  'That runner is from an older desktop app or runner: it cannot explore an app. Update it, or leave the job to any runner that fits':
    'Ten runner to starsza aplikacja desktopowa albo runner: nie umie eksplorować aplikacji. Zaktualizuj go albo zostaw zadanie dowolnemu pasującemu runnerowi',
  "That runner is from an older desktop app or runner: it cannot start signed in or use the organization's model. Update it, or leave the job to any runner that fits":
    'Ten runner to starsza aplikacja desktopowa albo runner: nie umie zacząć zalogowany ani użyć modelu organizacji. Zaktualizuj go albo zostaw zadanie dowolnemu pasującemu runnerowi',
  "That runner is from an older desktop app or runner: it cannot set an exploration's steps or time limit. Update it, or leave the job to any runner that fits":
    'Ten runner to starsza aplikacja desktopowa albo runner: nie umie ustawić liczby kroków ani limitu czasu eksploracji. Zaktualizuj go albo zostaw zadanie dowolnemu pasującemu runnerowi',
  "Only an administrator's runner with nobody at it can be shared": 'Wspólny może być tylko runner administratora, przy którym nikt nie siedzi',
  'Your keys are changed in the browser, signed in, not with an API token': 'Klucze zmienia się w przeglądarce po zalogowaniu, nie tokenem API',
  'A key is one line without spaces': 'Klucz to jedna linia bez spacji',
  'Anthropic API key': 'Klucz API Anthropic',
  'The model key for your agent runs on a shared runner; those runs are billed to it. The desktop app does not use it: it works with your own Claude sign-in.': 'Klucz modelu dla Twoich zadań agentów na wspólnym runnerze; ich koszt idzie na ten klucz. Aplikacja desktopowa go nie używa: pracuje na Twoim własnym logowaniu do Claude.',
  'OpenAI API key': 'Klucz API OpenAI',
  'For your agent runs with OpenAI models (Codex) on a shared runner; those runs are billed to it. The desktop app does not use it.':
    'Dla Twoich zadań agentów z modelami OpenAI (Codex) na wspólnym runnerze; ich koszt idzie na ten klucz. Aplikacja desktopowa go nie używa.',
  'OpenRouter API key': 'Klucz API OpenRouter',
  'For your agent runs through OpenRouter on a shared runner; they are paid with your OpenRouter credits. Claude Code works reliably there only with Anthropic models served by Anthropic: restrict your OpenRouter account to the Anthropic provider, or use a preset that does. The desktop app does not use it.':
    'Dla Twoich zadań agentów przez OpenRouter na wspólnym runnerze; płacisz za nie kredytami OpenRouter. Claude Code działa tam niezawodnie tylko z modelami Anthropic serwowanymi przez Anthropic: ogranicz swoje konto OpenRouter do dostawcy Anthropic albo użyj presetu, który to robi. Aplikacja desktopowa go nie używa.',
  'Z.AI API key': 'Klucz API Z.AI',
  'For your agent runs with GLM models on a shared runner, billed to your Z.AI balance. Use a key the Z.AI console labels Standard, created under Standard API Key; not a Compatible key and not a GLM Coding Plan key, whose terms do not allow this use. The desktop app does not use it.':
    'Dla Twoich zadań agentów z modelami GLM na wspólnym runnerze; koszt idzie na saldo Twojego konta Z.AI. Użyj klucza typu Standard (w konsoli Z.AI: Standard API Key), a nie klucza Compatible ani klucza z GLM Coding Plan, którego warunki nie pozwalają na takie użycie. Aplikacja desktopowa go nie używa.',
  'The API address must start with https://': 'Adres API musi zaczynać się od https://',
  'That is not one of the models the server can use': 'To nie jest żaden z modeli, których może używać serwer',
  'OpenRouter could not be reached, so its models cannot be listed; try again later': 'Nie udało się połączyć z OpenRouter, więc nie można pokazać jego modeli; spróbuj ponownie później',
  "OpenRouter's models are being fetched; try again shortly": 'Trwa pobieranie modeli OpenRouter; spróbuj ponownie za chwilę',
  'The monthly cap is an amount in US dollars': 'Miesięczny limit to kwota w dolarach USA',
  'The model declined to work on this request': 'Model odmówił pracy nad tym zleceniem',
  "OpenRouter did not say what the model's answer cost and its prices could not be had, so the run stopped":
    'OpenRouter nie podał, ile kosztowała odpowiedź modelu, a jego cennika nie udało się pobrać, więc zlecenie zatrzymano',
  'The arguments of this call are not valid JSON; make the call again': 'Argumenty tego wywołania nie są poprawnym JSON-em; wywołaj narzędzie ponownie',
  "The model's answer was cut off before it was complete": 'Odpowiedź modelu została ucięta, zanim była kompletna',

  // ---- AI agents: what a run reports, and what its requester is told ----
  Server: 'Serwer',
  'Reading the issue': 'Czytam zadanie',
  Cancelled: 'Anulowano',
  'Asked to stop': 'Poproszono o zatrzymanie',
  'The credential of the runner was revoked; the run is queued again': 'Token runnera unieważniono; zlecenie wróciło do kolejki',
  'The credential of that runner was revoked, so it takes no more work: choose another runner':
    'Token tego runnera unieważniono, więc nie bierze on już pracy: wybierz innego runnera',
  'The runner stopped answering; the run is queued again': 'Runner przestał odpowiadać; zlecenie wróciło do kolejki',
  'The server restarted; the run is queued again': 'Serwer został uruchomiony ponownie; zlecenie wróciło do kolejki',
  'The organization can only be read now; the run is queued again': 'Dane organizacji można teraz tylko przeglądać; zlecenie wróciło do kolejki',
  'The account of whoever asked for this run is suspended; the run is queued again': 'Konto osoby, która zleciła tę pracę, jest zawieszone; zlecenie wróciło do kolejki',
  'a comment': 'komentarz',
  'a change of status': 'zmiana statusu',
  "changes to the issue's fields": 'zmiany w polach zadania',
  subtasks: 'podzadania',
  'a new issue': 'nowe zadanie',
  'new issues': 'nowe zadania',
  'a work log': 'wpis czasu pracy',
  'pushing the branch': 'wypchnięcie gałęzi',
  'opening a pull request': 'otwarcie pull requesta',
  'the agent run failed': 'zlecenie agenta nie powiodło się',
  'no summary': 'brak podsumowania',

  // ---- knowledge base ----
  Page: 'strona',
  Space: 'przestrzeń',
  'A page needs a title': 'Strona musi mieć tytuł',
  'The page is larger than 1 MB; split it into several pages': 'Strona jest większa niż 1 MB; podziel ją na kilka stron',
  'The parent page is in another space': 'Strona nadrzędna jest w innej przestrzeni',
  'The parent page does not exist': 'Strona nadrzędna nie istnieje',
  'This page mirrors Confluence; detach it to edit': 'Ta strona jest kopią z Confluence; odłącz ją, żeby edytować',
  'This page mirrors Confluence, which decides where it sits; detach it to move it':
    'Ta strona jest kopią z Confluence i to Confluence decyduje o jej miejscu; odłącz ją, żeby ją przenieść',
  'A page cannot be moved under itself or one of its own descendants': 'Strony nie można przenieść pod nią samą ani pod żadną z jej stron podrzędnych',
  'This page has pages under it; delete them too, or move them first': 'Ta strona ma strony podrzędne; usuń je razem z nią albo najpierw je przenieś',
  'Choose at least one task': 'Wybierz co najmniej jeden punkt',
  'There is no such template': 'Nie ma takiego szablonu',
  'A space key is 2 to 10 letters and digits, starting with a letter': 'Klucz przestrzeni to od 2 do 10 liter i cyfr, zaczyna się od litery',

  // ---- Confluence import ----
  Import: 'import',
  'The Confluence address must start with https://': 'Adres Confluence musi zaczynać się od https://',
  'That does not look like a Confluence address, e.g. https://example.atlassian.net/wiki': 'To nie wygląda na adres Confluence, np. https://example.atlassian.net/wiki',
  'Connect the organization to Atlassian Cloud, or set the Confluence address and token first':
    'Połącz organizację z Atlassian Cloud albo najpierw ustaw adres i token Confluence',
  'Confluence rejected the token': 'Confluence odrzuciło token',
  "Confluence refused access; the token's account may not be allowed to see this": 'Confluence odmówiło dostępu; konto, do którego należy token, może nie mieć do tego uprawnień',
  'Confluence has nothing at that address; check the address and the space key': 'Pod tym adresem Confluence nic nie ma; sprawdź adres i klucz przestrzeni',
  'Confluence on the connected Atlassian site does not have that page or space, or does not show it to the account that connected':
    'Confluence na połączonej witrynie Atlassiana nie ma tej strony ani przestrzeni albo nie pokazuje jej kontu, które się połączyło',
  'Confluence keeps sending more pages of results than a space can have': 'Confluence wciąż przysyła kolejne strony wyników, więcej, niż może mieć jedna przestrzeń',
  'Name the Confluence space to import': 'Podaj przestrzeń Confluence do zaimportowania',
  'The address points to another server; enter the token for it': 'Adres wskazuje inny serwer; podaj token do niego',
  'Confluence sent no body for this page': 'Confluence nie przysłało treści tej strony',
  // two-way sync (TEAM-58)
  'This page mirrors Confluence, where its title is changed; detach it to rename it here': 'Ta strona jest kopią z Confluence i tam zmienia się jej tytuł; odłącz ją, żeby zmienić tytuł tutaj',
  "Confluence refused the change; the token's account may not be allowed to edit this page": 'Confluence odrzuciło zmianę; konto, do którego należy token, może nie mieć prawa edytować tej strony',
  'Confluence sent a page without an id': 'Confluence przysłało stronę bez identyfikatora',
  'Pages with attachments can be edited only in Confluence for now': 'Strony z załącznikami można na razie edytować tylko w Confluence',
  'Confluence formats this page in ways the wiki cannot keep (such as underline, colour or alignment); edit it in Confluence':
    'Confluence formatuje tę stronę w sposób, którego baza wiedzy nie zachowa (np. podkreślenie, kolor albo wyrównanie); edytuj ją w Confluence',
  'This page has merged table cells, which the wiki cannot keep; edit it in Confluence': 'Ta strona ma scalone komórki tabeli, których baza wiedzy nie zachowa; edytuj ją w Confluence',
  'This page has table cells with several paragraphs, lists or blocks, which the wiki cannot keep; edit it in Confluence':
    'Ta strona ma komórki tabeli z kilkoma akapitami, listami albo blokami, których baza wiedzy nie zachowa; edytuj ją w Confluence',
  'This page has inline comments, which writing it back from the wiki would resolve; edit it in Confluence':
    'Ta strona ma komentarze w tekście, które zapis z bazy wiedzy by rozwiązał; edytuj ją w Confluence',
  'This page does not come back from the wiki exactly as Confluence has it; edit it in Confluence':
    'Ta strona nie wraca z bazy wiedzy dokładnie taka, jaką ma Confluence; edytuj ją w Confluence',
  'Confluence has elements on this page that the copy here does not keep, so these edits cannot be sent; detach the page to keep them here':
    'Confluence ma na tej stronie elementy, których tutejsza kopia nie przechowuje, więc tych zmian nie da się wysłać; odłącz stronę, aby zachować je tutaj',
  "Elements kept from Confluence (such as macros) were removed from this page here; restore them from the page's history, or detach the page":
    'Elementy zachowane z Confluence (np. makra) zostały tutaj usunięte z tej strony; przywróć je z historii strony albo odłącz stronę',
  'The push of this page to Confluence stopped unexpectedly; it goes with the next sync':
    'Wysyłanie tej strony do Confluence nieoczekiwanie się przerwało; pójdzie przy następnej synchronizacji',
  'The page was changed in Confluence after the version these edits started from; neither side was overwritten':
    'Strona została zmieniona w Confluence po wersji, od której zaczęły się te zmiany; żadna ze stron nie została nadpisana',
  'The page could not be converted to Markdown': 'Nie udało się przekształcić strony na Markdown',
  // pages made and deleted here (TEAM-58)
  'This space is not synced both ways with Confluence, so its pages can be deleted only here':
    'Ta przestrzeń nie jest synchronizowana z Confluence w obie strony, więc jej strony można usunąć tylko tutaj',
  'This space was imported from one Confluence page down, so a page at its top would land outside it in Confluence; move this page under another page to create it there':
    'Tę przestrzeń zaimportowano od jednej strony Confluence w dół, więc strona na jej najwyższym poziomie trafiłaby w Confluence poza nią; przenieś tę stronę pod inną stronę, aby utworzyć ją tam',
  'The page above this one is not in Confluence and will not be sent there; move this page under a page that is to create it in Confluence':
    'Strony nadrzędnej nie ma w Confluence i nie zostanie tam wysłana; przenieś tę stronę pod stronę, która tam jest, aby utworzyć ją w Confluence',
  'Confluence already has another page with this title in the space; rename this page to create it there':
    'Confluence ma już w tej przestrzeni inną stronę o tym tytule; zmień tytuł tej strony, aby utworzyć ją tam',
  "Confluence refused to create the page; the token's account may not be allowed to add pages to this space":
    'Confluence odmówiło utworzenia strony; konto, do którego należy token, może nie mieć prawa dodawać stron w tej przestrzeni',
  "Confluence refused to move the page to the trash; the token's account may not be allowed to delete it":
    'Confluence odmówiło przeniesienia strony do kosza; konto, do którego należy token, może nie mieć prawa jej usunąć',
  // conflicts resolved here (TEAM-58)
  'This page has no conflict with Confluence to resolve': 'Ta strona nie ma konfliktu z Confluence do rozwiązania',
  'The conflict changed since it was shown, as a sync read Confluence again; look at both versions again':
    'Konflikt zmienił się od chwili, gdy go pokazano, bo synchronizacja ponownie odczytała Confluence; obejrzyj obie wersje jeszcze raz',
  "Confluence's version of this page could not be read; sync the space again to compare both versions":
    'Nie udało się odczytać wersji tej strony z Confluence; zsynchronizuj przestrzeń ponownie, aby porównać obie wersje',
  "This space is not synced both ways with Confluence, so the edits made here cannot go there; switch two-way sync on first, or keep Confluence's version":
    'Ta przestrzeń nie jest synchronizowana z Confluence w obie strony, więc zmiany wprowadzone tutaj nie mogą tam trafić; najpierw włącz synchronizację w obie strony albo zachowaj wersję z Confluence',
  'The organization now reaches another Confluence site than the one this page came from; sync the space first':
    'Organizacja łączy się teraz z inną witryną Confluence niż ta, z której pochodzi ta strona; najpierw zsynchronizuj przestrzeń',
  "Confluence's version of this page could not be converted to Markdown; detach the page to keep the edits made here":
    'Nie udało się przekształcić wersji tej strony z Confluence na Markdown; odłącz stronę, aby zachować zmiany wprowadzone tutaj',

  // ---- Jira: sending changes ----
  'The keys of this project come from another system; an issue cannot be created in it this way': 'Klucze tego projektu nadaje inny system; w ten sposób nie można w nim utworzyć zadania',
  'What this was created from changed meanwhile; try again': 'To, z czego miało powstać, zmieniło się w międzyczasie; spróbuj ponownie',
  "Jira refused the change; the token's account may not be allowed to make it": 'Jira odrzuciła zmianę; konto, do którego należy token, może nie mieć do niej uprawnień',
  "Jira no longer has it, or does not show it to the token's account": 'Nie ma tego już w Jirze albo konto, do którego należy token, tego nie widzi',
  'Jira did not say which issue it created': 'Jira nie podała, które zadanie utworzyła',
  'Jira did not say which comment it added': 'Jira nie podała, który komentarz dodała',
  'Jira did not answer with the comment': 'Jira nie odesłała komentarza',
  'Jira did not say which work log it added': 'Jira nie podała, który wpis czasu pracy dodała',
  "Jira did not say the project's id": 'Jira nie podała identyfikatora projektu',
  'Jira did not say which file it attached': 'Jira nie podała, który plik dołączyła',
  'Its parent is not in Jira; an issue below it cannot be made there': 'Zadania nadrzędnego nie ma w Jirze, więc nie można tam pod nim utworzyć zadania',
  'Jira makes a subtask only under a parent it has; create the parent first': 'Jira tworzy podzadanie tylko pod zadaniem, które ma; najpierw utwórz zadanie nadrzędne',
  'Jira did not say whether it created the issue. Look in Jira before trying again: if it did, it comes here with the next import': 'Jira nie odpowiedziała, czy utworzyła zadanie. Zanim spróbujesz ponownie, sprawdź w Jirze: jeśli powstało, pojawi się tu przy następnym imporcie',
  'What changes in this project goes to Jira; a file cannot be imported into it': 'Zmiany w tym projekcie trafiają do Jiry; nie można do niego importować pliku',
  'An issue is being created in Jira from here right now; this one comes with the next import': 'Właśnie trwa tworzenie stąd zadania w Jirze; to zadanie pojawi się przy następnym imporcie',
  'Type the project\'s key to delete it': 'Aby usunąć projekt, wpisz jego klucz',
  'Changes in this project go to Jira; switch that off first': 'Zmiany z tego projektu trafiają do Jiry; najpierw wyłącz ich wysyłanie',
  'Not every issue came through whole, so the project stays tied to Jira: import it again to bring the rest, or let go of Jira in the Jira settings':
    'Nie wszystkie zadania przeszły w całości, więc projekt pozostaje powiązany z Jirą: zaimportuj go ponownie, aby pobrać resztę, albo odłącz go od Jiry w ustawieniach Jiry',
  'This project is being imported from Jira; wait until that is done or cancel it':
    'Ten projekt jest właśnie importowany z Jiry; poczekaj na koniec importu albo go anuluj',
  'Whoever switched on sending changes to Jira no longer owns the organization; switch it on again':
    'Osoba, która włączyła wysyłanie zmian do Jiry, nie jest już właścicielem organizacji; włącz je ponownie',
  'The account of whoever switched on sending changes to Jira is suspended; it goes on once the account is restored, or another owner switches it on again':
    'Konto osoby, która włączyła wysyłanie zmian do Jiry, jest zawieszone; wysyłanie ruszy dalej, gdy konto zostanie przywrócone albo inny właściciel włączy je ponownie',
  'The account of the owner this project is read from Jira for is suspended; it is read again once the account is restored, or another owner imports it':
    'Konto właściciela, w którego imieniu ten projekt jest odczytywany z Jiry, jest zawieszone; projekt będzie znów odczytywany, gdy konto zostanie przywrócone albo zaimportuje go inny właściciel',
  'Nobody who imported this project from Jira or connected the organization to Atlassian owns it any more; import it again':
    'Nikt, kto zaimportował ten projekt z Jiry albo połączył organizację z Atlassianem, nie jest już jej właścicielem; zaimportuj go ponownie',
  'This project came from a file, so it is not read from Jira': 'Ten projekt pochodzi z pliku, więc nie jest odczytywany z Jiry',
  'Whoever started the import no longer owns the organization': 'Osoba, która rozpoczęła import, nie jest już właścicielem organizacji',
  'Changes can be sent to Jira Cloud only': 'Zmiany można wysyłać tylko do Jira Cloud',
  'Jira sent the issue without a creation date': 'Jira przysłała zadanie bez daty utworzenia',
  'The description in Jira holds pictures, macros or formatting that would be lost; change the text in Jira':
    'Opis w Jirze zawiera obrazy, makra lub formatowanie, które by przepadły; zmień tekst w Jirze',
  'Jira accepted the change and did not make it': 'Jira przyjęła zmianę, ale jej nie wykonała',
  'The comment in Jira holds pictures, macros or formatting that would be lost; change the text in Jira':
    'Komentarz w Jirze zawiera obrazy, makra lub formatowanie, które by przepadły; zmień tekst w Jirze',
  'Jira has no priority that stands for this one': 'Jira nie ma priorytetu odpowiadającego temu',
  'Its parent is not in Jira': 'Zadania nadrzędnego nie ma w Jirze',
  'Jira has no field for story points': 'Jira nie ma pola na story pointy',
  'A comment changed here is no longer in Jira': 'Komentarza zmienionego tutaj nie ma już w Jirze',
  'Jira has no link type that stands for this one': 'Jira nie ma rodzaju powiązania odpowiadającego temu',
  'Jira no longer has the issue under this key, or does not show it to the account': 'W Jirze nie ma już zadania o tym kluczu albo konto go nie widzi',
  'Import the project from Jira first': 'Najpierw zaimportuj projekt z Jiry',
  'Changes of this project do not go to Jira': 'Zmiany tego projektu nie trafiają do Jiry',
  'This project is not tied to Jira': 'Ten projekt nie jest powiązany z Jirą',
  'Jira did not say what it made': 'Jira nie podała, co utworzyła',
  Conflict: 'konflikt',
  Problem: 'problem',

  // ---- Jira import ----
  Upload: 'przesłany plik',
  // Names the import gives to what it creates stay as they are.
  Jira: 'Jira',
  Task: 'Task',
  'The Jira address must start with https://': 'Adres Jiry musi zaczynać się od https://',
  // Jira, Confluence, the AI provider and GitHub alike.
  "This address leads to the server's internal network (this machine, a private or a link-local address), so the server does not send requests there; only the operator who runs this instance can allow it, in the server's settings":
    'Ten adres prowadzi do wewnętrznej sieci serwera (ten komputer, adres prywatny albo lokalny dla łącza), więc serwer nie wysyła tam żądań; zezwolić na niego może tylko operator instancji, w ustawieniach serwera',
  'That does not look like a Jira address, e.g. https://example.atlassian.net': 'To nie wygląda na adres Jiry, np. https://example.atlassian.net',
  'Connect the organization to Atlassian Cloud, or set the Jira address and token first':
    'Połącz organizację z Atlassian Cloud albo najpierw ustaw adres i token Jiry',
  "The organization's Atlassian connection now reaches another site; start again": 'Połączenie organizacji z Atlassianem prowadzi teraz do innej witryny; zacznij od nowa',
  'Jira rejected the token': 'Jira odrzuciła token',
  "the time a read may spend on Jira's files ran out": 'skończył się czas, jaki odczyt może poświęcić na pliki z Jiry',
  'Jira sent something other than the file': 'Jira przysłała coś innego niż plik',
  "Jira refused access; the token's account may not be allowed to see this": 'Jira odmówiła dostępu; konto, do którego należy token, może nie mieć do tego uprawnień',
  'The import was cancelled': 'Import został anulowany',
  'Jira has nothing at that address; check the address and the project key': 'Pod tym adresem Jira nic nie ma; sprawdź adres i klucz projektu',
  'Jira on the connected Atlassian site does not have that project or issue, or does not show it to the account that connected':
    'Jira na połączonej witrynie Atlassiana nie ma tego projektu ani zadania albo nie pokazuje go kontu, które się połączyło',
  'the request was not understood': 'żądanie nie zostało zrozumiane',
  'Jira did not send the whole backlog of the board': 'Jira nie przysłała całego backlogu tablicy',
  'Jira did not send the columns of the board': 'Jira nie przysłała kolumn tablicy',
  'Jira lists no board for the project': 'Jira nie pokazuje żadnej tablicy tego projektu',
  'Jira keeps sending more pages than a listing can have': 'Jira wciąż przysyła kolejne strony, więcej, niż może mieć jedna lista',
  'That import has already finished': 'Ten import już się zakończył',
  'Name the Jira project by its key, e.g. WEB': 'Podaj klucz projektu w Jirze, np. WEB',
  'The file has no column with issue keys. Export from Jira with “Export CSV (all fields)”, or choose which column holds the keys.':
    'Plik nie ma kolumny z kluczami zadań. Wyeksportuj dane z Jiry przez „Eksport → CSV (wszystkie pola)” albo wskaż, która kolumna zawiera klucze.',
  'No row of the file has an issue key such as WEB-12': 'Żaden wiersz pliku nie ma klucza zadania takiego jak WEB-12',
  'Jira sent it without a key or a creation date': 'Jira przysłała je bez klucza albo bez daty utworzenia',
  'An issue with this key already exists here and did not come from Jira': 'Zadanie o tym kluczu już tu istnieje i nie pochodzi z Jiry',
  'Edited here after it was imported; the newer version in Jira was not applied': 'Edytowane tutaj po imporcie; nowsza wersja z Jiry nie została zastosowana',
  'its comments or work logs are missing': 'brakuje komentarzy lub wpisów czasu pracy tego zadania',
  'its history is missing': 'brakuje historii tego zadania',
  'What was imported from Jira may be newer than this file; it was left as it is here':
    'To, co zaimportowano z Jiry, może być nowsze niż ten plik; zostało bez zmian',
  'The server stopped while this import was running. Run it again: what was already imported is kept.':
    'Serwer zatrzymał się w trakcie tego importu. Uruchom go ponownie: to, co już zaimportowano, zostaje.',
  'The import stopped unexpectedly; what it had imported is kept': 'Import zatrzymał się nieoczekiwanie; to, co zaimportował, zostaje',

  // ---- GitHub ----
  Repository: 'repozytorium',
  'Pull request': 'pull request',
  'The GitHub API address must start with https://': 'Adres API GitHuba musi zaczynać się od https://',
  'GitHub rejected the token': 'GitHub odrzucił token',
  'GitHub kept failing': 'GitHub wciąż zwracał błędy',
  'GitHub did not say where the default branch is': 'GitHub nie podał, gdzie jest gałąź domyślna',
  'GitHub did not say which pull request it opened': 'GitHub nie podał, który pull request otworzył',
  'That operator cannot be used with "drift"': 'Tego operatora nie można użyć z polem „drift”',
  'A repository is written owner/name, for example acme/web-shop': 'Repozytorium zapisuje się jako właściciel/nazwa, na przykład acme/web-shop',
  "That repository is not connected to this issue's project": 'To repozytorium nie jest podłączone do projektu tego zadania',
  'A branch name may contain letters, digits, dashes, dots, underscores and slashes': 'Nazwa gałęzi może zawierać litery, cyfry, myślniki, kropki, podkreślenia i ukośniki',
  'A pull request needs a branch other than the one it merges into': 'Pull request wymaga innej gałęzi niż ta, do której ma zostać zmergowany',
  'The title or the description is too long': 'Tytuł albo opis jest za długi',
  'Missing X-GitHub-Event': 'Brak nagłówka X-GitHub-Event',
  'The signature does not match': 'Podpis się nie zgadza',
  'The payload is not JSON': 'Treść nie jest poprawnym JSON-em',

  // ---- GitLab ----
  'That does not look like a GitLab address, e.g. https://gitlab.com': 'To nie wygląda na adres GitLaba, np. https://gitlab.com',
  'The GitLab address must start with https://': 'Adres GitLaba musi zaczynać się od https://',
  'There is no GitLab at this address': 'Pod tym adresem nie ma GitLaba',
  'Enter an access token from GitLab': 'Wpisz token dostępu z GitLaba',
  'The token needs the scope read_api (or api) to read merge requests': 'Token musi mieć zakres read_api (albo api), aby odczytywać merge requesty',
  'GitLab is not connected; an owner of the organization connects it in Settings → GitLab':
    'GitLab nie jest połączony; łączy go właściciel organizacji w Ustawienia → GitLab',
  'Projects of the GitLab at the current address are connected; disconnect them before you change the address':
    'Podłączone są projekty z GitLaba pod obecnym adresem; odłącz je, zanim zmienisz adres',
  'GitLab was connected anew meanwhile; try again': 'W tym czasie połączono GitLaba na nowo; spróbuj ponownie',
  'The GitHub module shows merge requests too, and it is switched off in this project; switch it on first':
    'Merge requesty pokazuje moduł GitHub, a jest w tym projekcie wyłączony; najpierw go włącz',
  'GitLab rejected the token: it is wrong, expired or revoked': 'GitLab odrzucił token: jest błędny, wygasł albo został unieważniony',
  'GitLab does not let the token read this; it needs the scope read_api and at least the role Reporter in the project':
    'GitLab nie pozwala tokenowi tego odczytać; potrzebny jest zakres read_api i co najmniej rola Reporter w projekcie',
  "GitLab does not have this project, or does not show it to the token's account": 'GitLab nie ma tego projektu albo nie pokazuje go kontu, do którego należy token',
  'GitLab sent the request on to another address, and team-hub does not follow it with the token; check the GitLab address':
    'GitLab przekierował żądanie pod inny adres, a team-hub nie idzie tam z tokenem; sprawdź adres GitLaba',
  "GitLab's list goes on at another address, and team-hub does not follow it with the token; check the GitLab address":
    'Dalszy ciąg listy z GitLaba jest pod innym adresem, a team-hub nie idzie tam z tokenem; sprawdź adres GitLaba',
  'GitLab sent an answer team-hub cannot read; check the GitLab address': 'GitLab przysłał odpowiedź, której team-hub nie potrafi odczytać; sprawdź adres GitLaba',
  'GitLab sent more than team-hub reads at once; check the GitLab address':
    'GitLab przysłał więcej, niż team-hub odczytuje za jednym razem; sprawdź adres GitLaba',
  'GitLab answers too slowly, so nothing was read; team-hub tries again later':
    'GitLab odpowiada zbyt wolno, więc nic nie odczytano; team-hub spróbuje ponownie później',
  'GitLab does not let the token add a webhook; it needs the scope api and at least the role Maintainer in the project':
    'GitLab nie pozwala tokenowi dodać webhooka; potrzebny jest zakres api i co najmniej rola Maintainer w projekcie',
  "GitLab does not take the webhook; if it and this instance are in one network, GitLab's administrator allows that in Admin → Settings → Network → Outbound requests":
    'GitLab nie przyjmuje webhooka; jeśli działa w tej samej sieci co ta instancja, pozwala na to jego administrator w Admin → Settings → Network → Outbound requests',
  'GitLab tried its webhook and nothing arrived here; check that GitLab can reach the address of this instance':
    'GitLab wypróbował webhook, ale nic tu nie dotarło; sprawdź, czy GitLab może połączyć się z adresem tej instancji',
  'GitLab is being read for somebody right now; try again in a moment': 'Ktoś właśnie odczytuje dane z GitLaba; spróbuj za chwilę',
  'GitLab is asked too often now and wants team-hub to wait; try again later': 'GitLab dostaje teraz za dużo zapytań i każe team-hubowi czekać; spróbuj później',
  'GitLab was switched off or disconnected meanwhile, so nothing was read': 'W tym czasie GitLab wyłączono albo odłączono, więc nic nie odczytano',
  'This repository is being read right now; try again in a moment': 'To repozytorium jest właśnie odczytywane; spróbuj za chwilę',

  // ---- Atlassian Cloud: the instance's OAuth app and an organization's connection ----
  "That is not a client id: copy it from the app's settings in Atlassian's developer console":
    'To nie jest identyfikator klienta: skopiuj go z ustawień aplikacji w konsoli deweloperskiej Atlassiana',
  'The administrator of this instance has not set up the Atlassian app yet': 'Administrator tej instancji nie skonfigurował jeszcze aplikacji Atlassiana',
  "The delivery is not signed by this instance's Atlassian app": 'Ta wiadomość nie jest podpisana przez aplikację Atlassiana tej instancji',
  "The owner who connected Atlassian is no longer in this organization, so Jira's webhooks stopped; an owner connects to Atlassian again":
    'Właściciel, który połączył Atlassiana, nie należy już do tej organizacji, więc webhooki Jiry przestały działać; właściciel musi ponownie połączyć się z Atlassianem',
  "Reconnect to Atlassian to grant manage:jira-webhook: the organization's connection was made before Jira's webhooks needed it":
    'Połącz się ponownie z Atlassianem, aby przyznać manage:jira-webhook: połączenie organizacji powstało, zanim webhooki Jiry go potrzebowały',
  'Jira did not say which webhooks it registered': 'Jira nie podała, które webhooki zarejestrowała',
  'Atlassian cannot be reached; try again later': 'Nie można połączyć się z Atlassianem; spróbuj ponownie później',
  'Atlassian did not list the sites the access reaches; connect again': 'Atlassian nie podał witryn, do których daje dostęp; połącz ponownie',
  'An organization is connected to Atlassian in the browser, signed in, not with an API token':
    'Organizację łączy się z Atlassianem w przeglądarce, po zalogowaniu, nie tokenem API',
  'This connection did not start here, or took too long; connect again': 'To połączenie nie zaczęło się tutaj albo trwało zbyt długo; połącz ponownie',
  'This connection was started in another organization; switch back to it and connect again':
    'To połączenie rozpoczęto w innej organizacji; przełącz się z powrotem na nią i połącz ponownie',
  'Atlassian did not send the connection back': 'Atlassian nie odesłał połączenia',
  'The access was not granted on Atlassian': 'Na stronie Atlassiana nie udzielono dostępu',
  'Atlassian did not send an authorization code': 'Atlassian nie przesłał kodu autoryzacji',
  'Atlassian did not accept the authorization; connect again': 'Atlassian nie przyjął autoryzacji; połącz ponownie',
  'The Atlassian account reaches no site this app may use; ask a site administrator to grant it access':
    'Konto Atlassiana nie ma dostępu do żadnej witryny, z której ta aplikacja może korzystać; poproś administratora witryny o nadanie dostępu',
  'There is no site to choose: connect to Atlassian first': 'Nie ma witryny do wyboru: najpierw połącz się z Atlassianem',
  'The access does not reach that site': 'Ten dostęp nie obejmuje tej witryny',
  'An owner still has to choose the Atlassian site of this organization': 'Właściciel musi jeszcze wybrać witrynę Atlassiana dla tej organizacji',
  'This organization is not connected to Atlassian': 'Ta organizacja nie jest połączona z Atlassianem',
  'The connection to Atlassian has stopped working; an owner of the organization connects it again':
    'Połączenie z Atlassianem przestało działać; właściciel organizacji musi połączyć je ponownie',
  'Atlassian did not renew the access; try again later': 'Atlassian nie odnowił dostępu; spróbuj ponownie później',
  'Sign in to TeamHub, then connect to Atlassian again': 'Zaloguj się do TeamHub, a potem połącz z Atlassianem ponownie',

  // ---- Single sign-on: an organization's identity provider and its domains ----
  'Single sign-on is set up in the browser by an owner who signed in with a password':
    'Logowanie jednokrotne konfiguruje w przeglądarce właściciel, który zalogował się hasłem',
  'Enter the issuer as the identity provider gives it: an address that starts with https://, without a query':
    'Podaj wystawcę (issuer) tak, jak podaje go dostawca tożsamości: adres zaczynający się od https://, bez parametrów po znaku zapytania',
  'This Microsoft address lets in accounts of any company, or personal ones; enter the issuer of your own tenant, with its ID':
    'Ten adres Microsoftu wpuszcza konta dowolnej firmy albo konta osobiste; podaj wystawcę własnej dzierżawy, z jej identyfikatorem',
  'Enter the client ID the identity provider gave the application': 'Podaj identyfikator klienta, który dostawca tożsamości nadał aplikacji',
  'That is not a client secret: copy it from the identity provider': 'To nie jest tajny klucz klienta: skopiuj go od dostawcy tożsamości',
  'Enter the client secret as well: a stored one is not sent to another issuer':
    'Podaj też tajny klucz klienta: zapisany klucz nie jest wysyłany do innego wystawcy',
  'Enter the identity provider first': 'Najpierw podaj dostawcę tożsamości',
  'Test the sign-in first: people can use it once a test has gone through': 'Najpierw przetestuj logowanie: będzie można z niego korzystać po udanym teście',
  'This domain has no company sign-in here. Sign in with your password, or ask an owner of your organization':
    'Ta domena nie ma tu logowania firmowego. Zaloguj się hasłem albo zapytaj właściciela swojej organizacji',
  "Your company's sign-in does not work right now. Try again in a while, or tell whoever runs your organization in TeamHub":
    'Logowanie Twojej firmy teraz nie działa. Spróbuj ponownie za jakiś czas albo daj znać osobie, która zarządza Twoją organizacją w TeamHub',
  'This sign-in took too long or was already finished. Start again': 'To logowanie trwało za długo albo już je dokończono. Zacznij od nowa',
  "Your company's sign-in does not let this account in here. If you were invited, open the link in the invitation, or ask an owner for a new one if it has run out. If you have a password, sign in with it: you are then led to your company's page, or you connect your company account in your profile":
    'Logowanie Twojej firmy nie wpuszcza tu tego konta. Jeśli masz zaproszenie, otwórz link, który w nim jest, a gdy wygasł, poproś właściciela o nowy. Jeśli masz hasło, zaloguj się nim: przejdziesz wtedy na stronę swojej firmy albo połączysz konto firmowe w swoim profilu',
  'How you sign in is changed in the browser, signed in, not with an API token': 'Sposób logowania zmienia się w przeglądarce, po zalogowaniu, a nie tokenem API',
  'The administrator of this instance signs in with a password alone': 'Administrator tej instancji loguje się tylko hasłem',
  'Let your organization’s people sign in there first': 'Najpierw pozwól osobom z organizacji logować się kontem firmowym',
  'Your organization lets its members in only with a company account. Sign in with it in the browser':
    'Twoja organizacja wpuszcza członków tylko kontem firmowym. Zaloguj się nim w przeglądarce',
  'This organization does not ask you for a company account. Sign in with your password': 'Ta organizacja nie wymaga od Ciebie konta firmowego. Zaloguj się hasłem',
  'Your company account is connected already': 'Twoje konto firmowe jest już połączone',
  'The people of this organization do not sign in with a company account': 'Osoby z tej organizacji nie logują się kontem firmowym',
  'The identity provider was changed meanwhile; try again': 'W tym czasie zmieniono dostawcę tożsamości; spróbuj ponownie',
  'The identity provider cannot be reached or does not answer in time; check the issuer, or try again later':
    'Dostawca tożsamości jest nieosiągalny albo nie odpowiada na czas; sprawdź wystawcę albo spróbuj ponownie później',
  'There is no OpenID Connect provider at this issuer: its settings (/.well-known/openid-configuration) cannot be read there':
    'Pod adresem tego wystawcy nie ma dostawcy OpenID Connect: nie da się tam odczytać jego ustawień (/.well-known/openid-configuration)',
  'The identity provider goes by another issuer than the one entered; enter it exactly as the provider gives it, with or without a slash at the end':
    'Dostawca tożsamości przedstawia się jako inny wystawca niż podany; wpisz go dokładnie tak, jak podaje go dostawca, z ukośnikiem na końcu albo bez',
  'The identity provider signs its ID tokens in a way TeamHub does not accept; choose RS256 or ES256 there':
    'Dostawca tożsamości podpisuje tokeny ID w sposób, którego TeamHub nie przyjmuje; wybierz tam RS256 albo ES256',
  'The identity provider did not let you in: the sign-in was cancelled, or your account there may not use this application':
    'Dostawca tożsamości nie wpuścił Cię: logowanie anulowano albo Twoje konto nie ma tam dostępu do tej aplikacji',
  "The identity provider refused the request; check that the application there is a web application with the authorization code flow, and that TeamHub's redirect address is entered there":
    'Dostawca tożsamości odrzucił żądanie; sprawdź, czy aplikacja jest tam aplikacją internetową z przepływem kodu autoryzacji (authorization code flow) i czy podano tam adres powrotny TeamHub',
  'The identity provider does not accept the client ID or the client secret; check both, and whether the secret has expired':
    'Dostawca tożsamości nie przyjmuje identyfikatora klienta albo tajnego klucza klienta; sprawdź jedno i drugie oraz to, czy klucz nie wygasł',
  'The identity provider let you in, but gave no ID token for it; check the redirect address entered there, then try again':
    'Dostawca tożsamości wpuścił Cię, ale nie wydał tokenu ID; sprawdź podany tam adres powrotny i spróbuj ponownie',
  'The ID token is signed with a key the identity provider does not publish; try again in a minute':
    'Token ID jest podpisany kluczem, którego dostawca tożsamości nie publikuje; spróbuj ponownie za minutę',
  "The time in the ID token does not match this server's clock; one of the two clocks is wrong":
    'Czas w tokenie ID nie zgadza się z zegarem tego serwera; jeden z tych dwóch zegarów jest źle ustawiony',
  'The ID token was not issued by this provider for this application and this sign-in, so TeamHub does not accept it':
    'Tego tokenu ID nie wydał ten dostawca dla tej aplikacji i tego logowania, więc TeamHub go nie przyjmuje',
  'The identity provider gives no email address; add the email claim to the ID token there':
    'Dostawca tożsamości nie podaje adresu e-mail; dodaj tam pole email do tokenu ID',
  'The identity provider says that your email address is not verified; verify it there':
    'Według dostawcy tożsamości Twój adres e-mail nie jest zweryfikowany; zweryfikuj go tam',
  'Your Google account is not in a Google Workspace of a domain this organization has proven; prove the domain first':
    'Twoje konto Google nie należy do Google Workspace w domenie potwierdzonej przez tę organizację; najpierw potwierdź domenę',
  'Enter a domain, such as example.com': 'Podaj domenę, na przykład example.com',
  'An organization enters at most 20 domains': 'Organizacja może podać najwyżej 20 domen',
  'The TXT record is not there yet; DNS can take a while to show a new one, so try again later':
    'Rekordu TXT jeszcze nie widać; zanim nowy rekord pojawi się w DNS, może minąć trochę czasu, więc spróbuj ponownie później',
  'Another organization on this server has proven this domain; it has to remove it first':
    'Tę domenę potwierdziła już inna organizacja na tym serwerze; najpierw musi ją usunąć',
  'The DNS resolver of this server does not answer; try again later': 'Serwer DNS, z którego korzysta ten serwer, nie odpowiada; spróbuj ponownie później',

  // ---- GitHub: the instance's GitHub App ----
  Installation: 'instalacja',
  'Sign in to TeamHub as an administrator, then try again': 'Zaloguj się do TeamHub jako administrator i spróbuj ponownie',
  'A GitHub organization name has only letters, digits and dashes': 'Nazwa organizacji GitHub składa się tylko z liter, cyfr i myślników',
  'A GitHub App is already registered; remove it before registering another': 'Aplikacja GitHub jest już zarejestrowana; usuń ją, zanim zarejestrujesz kolejną',
  'The GitHub App is registered in the browser, signed in, not with an API token': 'Aplikację GitHub rejestruje się w przeglądarce, po zalogowaniu, a nie tokenem API',
  'GitHub did not send the app back': 'GitHub nie odesłał aplikacji',
  'This registration did not start here, or took over an hour; start it again': 'Ta rejestracja nie zaczęła się tutaj albo trwała ponad godzinę; zacznij ją od nowa',
  "GitHub did not send the app's id": 'GitHub nie przesłał identyfikatora aplikacji',
  'GitHub did not say which installation was made': 'GitHub nie podał, która instalacja powstała',
  'GitHub did not send the sign-in back': 'GitHub nie odesłał autoryzacji',
  'This connection did not start here, or took over an hour; connect again': 'To połączenie nie zaczęło się tutaj albo trwało ponad godzinę; połącz ponownie',
  'The authorization was declined on GitHub': 'Autoryzację odrzucono na GitHubie',
  'GitHub did not send an authorization code': 'GitHub nie przesłał kodu autoryzacji',
  'Your GitHub account cannot see this installation': 'Twoje konto GitHub nie widzi tej instalacji',
  'Connect an installation in the browser, signed in, not with an API token':
    'Instalację podłącza się w przeglądarce, po zalogowaniu, a nie tokenem API',
  'Link your own GitHub account in your profile first, then finish connecting: TeamHub checks with it that you manage this installation on GitHub':
    'Najpierw połącz własne konto GitHub w swoim profilu, a potem dokończ połączenie: TeamHub sprawdza nim, czy zarządzasz tą instalacją na GitHubie',
  'No installation in the payload': 'Brak instalacji w treści zdarzenia',
  'No GitHub App is registered': 'Nie zarejestrowano aplikacji GitHub',
  'GitHub did not say whose account this is': 'GitHub nie podał, czyje to konto',
  'Your GitHub account is linked in the browser, signed in, not with an API token': 'Konto GitHub łączy się w przeglądarce po zalogowaniu, nie tokenem API',
  'Another person on this instance has linked this GitHub account': 'Ktoś inny na tej instancji połączył już to konto GitHub',
  'Sign in to TeamHub, then link your GitHub account again': 'Zaloguj się do TeamHub i połącz konto GitHub jeszcze raz',
  'This link did not start here, or took over an hour; link your account again': 'To łączenie nie zaczęło się tutaj albo trwało ponad godzinę; połącz konto jeszcze raz',
  'The GitHub address must start with https://': 'Adres GitHuba musi zaczynać się od https://',
  'GitHub did not hand out an installation token': 'GitHub nie wydał tokenu instalacji',
  'GitHub described the installation in a way TeamHub does not understand': 'GitHub opisał instalację w sposób, którego TeamHub nie rozumie',

  // ---- GitHub: the log of webhook deliveries ----
  pong: 'pong',
  'no repository in the payload': 'brak repozytorium w treści zdarzenia',
  'this repository is not connected to a project': 'to repozytorium nie jest podłączone do żadnego projektu',
  'not a branch push': 'push nie dotyczy gałęzi',
  'not a branch': 'to nie gałąź',
  'no branch name': 'brak nazwy gałęzi',
  'no pull request in the payload': 'brak pull requesta w treści zdarzenia',
  'incomplete pull request': 'niekompletne dane pull requesta',
  'review recorded': 'zapisano review',
  'older review ignored': 'pominięto starsze review',
  'another review dismissed': 'odrzucono inne review niż zapisane',
  "the author's own comments": 'własne komentarze autora',
  'no commit in the payload': 'brak commita w treści zdarzenia',
  'check state not understood': 'nierozpoznany stan testów',
  'event not handled': 'zdarzenie nieobsługiwane',
  'no installation in the payload': 'brak instalacji w treści zdarzenia',
  'unknown installation': 'nieznana instalacja',
  'the installation does not reach this repository': 'instalacja nie ma dostępu do tego repozytorium',
  'installation created': 'utworzono instalację',
  'installation removed': 'odinstalowano aplikację',
  'installation suspended': 'wstrzymano instalację',
  'installation resumed': 'wznowiono instalację',
  'installation changed': 'zmieniono instalację',
  'repositories read again': 'repozytoria wczytane ponownie',
  'repository removed': 'repozytorium usunięte',
  'repository recorded': 'repozytorium zapisane',
  'No repository in the payload': 'Brak repozytorium w treści zdarzenia',
  'repositories added': 'dodano repozytoria',
  'repositories removed': 'usunięto repozytoria',
  passing: 'przechodzą',
  failing: 'nie przechodzą',
  running: 'trwają',
  'issue gone': 'zadanie już nie istnieje',

  // ---- custom fields ----
  'Only a field of the type select has options': 'Opcje ma tylko pole typu lista',
  'That option does not belong to this field': 'Ta opcja nie należy do tego pola',
  'Only an archived field can be deleted': 'Usunąć można tylko pole zarchiwizowane',
  'The fields of the project have changed since you looked; load the page again': 'Pola projektu zmieniły się w międzyczasie; wczytaj stronę ponownie',
  'The fields of an issue are sent as an object: a value for each key': 'Pola zadania wysyła się jako obiekt: wartość dla każdego klucza',

  // ---- tests (e2e), reports, timeline ----
  Test: 'test',
  '"key" is required': 'Pole "key" jest wymagane',
  '"projectKey" is required': 'Pole "projectKey" jest wymagane',
  // Explorations for AI agents (TEAM-29): the MCP tools list_explorations and get_exploration.
  '"runId" is required': 'Pole "runId" jest wymagane',
  '"limit" is a whole number from 1 to 50': 'Pole "limit" to liczba całkowita od 1 do 50',
  'runIds must contain 1 to 50 positive integers': 'Pole „runIds” musi zawierać od 1 do 50 dodatnich liczb całkowitych',
  'beforeRunId must be a positive integer': 'Pole „beforeRunId” musi być dodatnią liczbą całkowitą',
  Exploration: 'eksploracja',
  'This is not an e2e report: it has no "run". Post the document the json reporter prints, or .e2e/report.json.':
    'To nie jest raport e2e: nie ma w nim pola "run". Wyślij dokument, który wypisuje reporter json, albo plik .e2e/report.json.',
  'The JUnit file is not UTF-8 text': 'Plik JUnit nie jest tekstem w UTF-8',
  'This is not a JUnit file: its root is neither <testsuites> nor <testsuite>': 'To nie jest plik JUnit: jego elementem głównym nie jest ani <testsuites>, ani <testsuite>',
  'The request has no body; post the run report': 'Żądanie nie ma treści; wyślij raport z przebiegu',
  // ---- tests (e2e): jobs, their settings, the files of a run ----
  'The job has ended: only the runner that carried it out may still send files to its run':
    'Uruchomienie się zakończyło: pliki do jego przebiegu może jeszcze wysłać tylko runner, który je wykonał',
  'The job has ended: only a recording may still be sent to its run': 'Uruchomienie się zakończyło: do jego przebiegu można jeszcze wysłać tylko nagranie',
  Job: 'uruchomienie testów',
  Result: 'wynik testu',
  Artifact: 'plik przebiegu',
  'This project has no repository to test: a project administrator sets it in Project settings → Tests, or connects one in Project settings → Code':
    'Ten projekt nie ma repozytorium do testowania: administrator projektu ustawia je w Ustawienia projektu → Testy albo podłącza w Ustawienia projektu → Kod',
  'The filter must be one line: test files, or a --grep pattern': 'Filtr musi mieścić się w jednym wierszu: pliki testów albo wzorzec --grep',
  'Only the runner that claimed this job can write to it': 'Do tego uruchomienia może pisać tylko runner, który je podjął',
  '"runnerId" is required: a name that stays the same for this runner': 'Pole "runnerId" jest wymagane: nazwa, która dla tego runnera się nie zmienia',
  "A runner sets a job's state to running or failed; finish ends it": 'Runner ustawia stan uruchomienia na running albo failed; kończy je finish',
  'That job belongs to another project': 'To uruchomienie należy do innego projektu',
  'Only a runner of an owner of the organization, with nobody at it, can be shared': 'Wspólny może być tylko runner właściciela organizacji, przy którym nikt nie siedzi',
  'the credential of its runner was revoked: start it again on another runner': 'token jego runnera unieważniono: uruchom je ponownie na innym runnerze',
  'the runner stopped answering': 'runner przestał odpowiadać',
  'the runner finished without sending a report': 'runner zakończył pracę, nie przysyłając raportu',
  'the runner finished without sending the tests it found': 'runner zakończył pracę, nie przysyłając znalezionych testów',
  'A commit is its hexadecimal id': 'Commit to jego identyfikator szesnastkowy',
  'Say which commit was checked out (PATCH the job with "commit") before sending its tests':
    'Zanim wyślesz testy, podaj, który commit został pobrany (PATCH zadania z polem "commit")',
  'That job runs the suite: its runner sends a report, not a list of tests': 'To zadanie uruchamia testy: jego runner wysyła raport, a nie listę testów',
  'This project has no repository to test': 'Ten projekt nie ma repozytorium do testowania',
  'This project has no app to explore: a project administrator sets its address in Project settings → Tests (App to explore)':
    'Ten projekt nie ma aplikacji do eksplorowania: administrator projektu ustawia jej adres w Ustawienia projektu → Testy (Aplikacja do eksplorowania)',
  'the runner finished without sending the report of the exploration': 'runner zakończył pracę, nie przysyłając raportu z eksploracji',
  'Say what the exploration is to find out: a goal in a sentence or a few': 'Napisz, czego eksploracja ma szukać: cel w jednym albo kilku zdaniach',
  'The goal of an exploration cannot start with -': 'Cel eksploracji nie może zaczynać się od -',
  "A session is the name a setup test of the suite saves it under, such as admin: letters, digits, '.', '_' and '-', at most 64 characters, starting with a letter or a digit":
    "Sesja to nazwa, pod którą zapisuje ją test przygotowawczy zestawu, na przykład admin: litery, cyfry, '.', '_' i '-', najwyżej 64 znaki, zaczynająca się od litery albo cyfry",
  // The steps and the time limit of an exploration (TEAM-133).
  'An exploration takes 1 to 100 steps': 'Eksploracja ma od 1 do 100 kroków',
  "An exploration's time limit is 3 minutes to 2 hours (180000 to 7200000 ms)": 'Limit czasu eksploracji to od 3 minut do 2 godzin (od 180000 do 7200000 ms)',
  // An exploration on the requester's own Codex (ChatGPT) sign-in (TEAM-134).
  "An exploration on your Codex sign-in goes to your own desktop app: pick it under Where it is carried out, or use the organization's key":
    'Eksploracja na Twoim logowaniu do Codex trafia do Twojej aplikacji desktopowej: wybierz ją w polu Gdzie ma być wykonane albo użyj klucza organizacji',
  "Your desktop app is not signed in to Codex: sign in under Settings → Codex (an older app: update it first), or use the organization's key":
    'Twoja aplikacja desktopowa nie jest zalogowana do Codex: zaloguj się w Ustawienia → Codex (starszą aplikację najpierw zaktualizuj) albo użyj klucza organizacji',
  'An exploration runs on the organization\'s key ("org"), on your own Codex sign-in ("codex-login") or on your own Claude subscription ("claude-login")':
    'Eksploracja działa na kluczu organizacji („org”), na Twoim własnym logowaniu do Codex („codex-login”) albo na Twojej własnej subskrypcji Claude („claude-login”)',
  "A Codex model is named like gpt-6.3-astra: lowercase letters, digits, '.' and '-', at most 64 characters, starting with a letter":
    "Model Codex ma nazwę taką jak gpt-6.3-astra: małe litery, cyfry, '.' i '-', najwyżej 64 znaki, zaczynającą się od litery",
  "A scheduled exploration runs on the organization's key: an exploration on your Codex sign-in is started by you, on your desktop app":
    'Zaplanowana eksploracja działa na kluczu organizacji: eksplorację na swoim logowaniu do Codex uruchamiasz osobiście, w swojej aplikacji desktopowej',
  // An exploration on the requester's own Claude subscription (TEAM-157).
  "An exploration on your Claude subscription goes to your own desktop app: pick it under Where it is carried out, or use the organization's key":
    'Eksploracja na Twojej subskrypcji Claude trafia do Twojej aplikacji desktopowej: wybierz ją w polu Gdzie ma być wykonane albo użyj klucza organizacji',
  "Your desktop app does not see a Claude subscription: sign in to Claude Code with your Claude account on that computer (an older app: update it first), or use the organization's key":
    'Twoja aplikacja desktopowa nie widzi subskrypcji Claude: zaloguj się do Claude Code swoim kontem Claude na tym komputerze (starszą aplikację najpierw zaktualizuj) albo użyj klucza organizacji',
  "A Claude model is named like claude-sonnet-5-5: lowercase letters, digits, '.' and '-', at most 64 characters, starting with a letter":
    "Model Claude ma nazwę taką jak claude-sonnet-5-5: małe litery, cyfry, '.' i '-', najwyżej 64 znaki, zaczynającą się od litery",
  "A scheduled exploration runs on the organization's key: an exploration on your Claude subscription is started by you, on your desktop app":
    'Zaplanowana eksploracja działa na kluczu organizacji: eksplorację na swojej subskrypcji Claude uruchamiasz osobiście, w swojej aplikacji desktopowej',
  // The tests made from an exploration verified on the requester's own Claude subscription (TEAM-163).
  "Tests verified on your Claude subscription go to your own desktop app: pick it under Where they are verified, or use the organization's key":
    'Testy weryfikowane na Twojej subskrypcji Claude trafiają do Twojej aplikacji desktopowej: wybierz ją w polu Gdzie są weryfikowane albo użyj klucza organizacji',
  "Your desktop app cannot verify tests on a Claude subscription: sign in to Claude Code with your Claude account on that computer and update the app to 0.7.8 or newer, or use the organization's key":
    'Twoja aplikacja desktopowa nie może weryfikować testów na subskrypcji Claude: zaloguj się do Claude Code swoim kontem Claude na tym komputerze i zaktualizuj aplikację do wersji 0.7.8 lub nowszej albo użyj klucza organizacji',
  'Tests made from an exploration are verified on the organization\'s key ("org") or on your own Claude subscription ("claude-login")':
    'Testy z eksploracji są weryfikowane na kluczu organizacji („org”) albo na Twojej własnej subskrypcji Claude („claude-login”)',
  // A runner gives back an exploration its sign-in cannot carry out now (TEAM-156).
  "Only an exploration on its requester's own sign-in, or tests verified on their Claude subscription, are given back: any other job is finished, with the reason when it failed":
    'Oddać można tylko eksplorację na własnym logowaniu osoby, która ją zleciła, albo testy weryfikowane na jej subskrypcji Claude: każde inne zadanie się kończy, z powodem, gdy się nie udało',
  'The report of this exploration, or of this batch of tests, has arrived: finish the job instead of giving it back':
    'Raport tej eksploracji albo tej partii testów już dotarł: zakończ zadanie zamiast je oddawać',
  '"reason" is required: why the runner gives the job back': 'Pole „reason” jest wymagane: dlaczego runner oddaje zadanie',
  '"until" is a time like 2026-12-19T09:20:00Z: when the job can be taken again':
    'Pole „until” to czas w rodzaju 2026-12-19T09:20:00Z: kiedy zadanie można podjąć ponownie',
  // ... and what the runner says when it cannot explore on it (apps/desktop/core).
  "This computer is not signed in to Codex: sign in under Settings → Codex in the desktop app, then start the exploration again, or start it on the organization's key.":
    'Ten komputer nie jest zalogowany do Codex: zaloguj się w Ustawienia → Codex w aplikacji desktopowej i uruchom eksplorację ponownie albo uruchom ją na kluczu organizacji.',
  'Your Codex sign-in expires before this exploration would end: open a Codex thread in the desktop app to renew it, or sign in again under Settings → Codex.':
    'Twoje logowanie do Codex wygaśnie przed końcem tej eksploracji: otwórz wątek Codex w aplikacji desktopowej, żeby je odnowić, albo zaloguj się ponownie w Ustawienia → Codex.',
  'Exploring on a Codex sign-in needs an e2e in the suite that has e2e/oauth/chatgpt (0.25 or newer).':
    'Eksploracja na logowaniu do Codex wymaga w zestawie e2e, które ma e2e/oauth/chatgpt (0.25 lub nowsze).',
  "The organization has no model key for explorations in Settings → AI agents, so an exploration cannot name a model: leave the model out to use the suite's own":
    'Organizacja nie ma klucza do modelu dla eksploracji w Ustawienia → Agenci AI, więc eksploracja nie może wskazać modelu: pomiń model, żeby użyć własnego modelu zestawu',
  "The organization has spent this month's budget for the model, so an exploration cannot use its key: an owner raises the monthly cap in Settings → AI agents":
    'Organizacja wydała już tegomiesięczny budżet na model, więc eksploracja nie może użyć jej klucza: właściciel podnosi miesięczny limit w Ustawienia → Agenci AI',
  'The result of an exploration is no test and verifies no issue': 'Wynik eksploracji nie jest testem i nie weryfikuje żadnego zgłoszenia',
  'This run has no findings to file': 'Ten przebieg nie ma znalezisk do zgłoszenia',
  'Pick at least one finding to file': 'Wybierz co najmniej jedno znalezisko do zgłoszenia',
  'Every finding needs a summary': 'Każde znalezisko potrzebuje podsumowania',
  'A finding is filed as an issue of a standard type, not an epic or a subtask': 'Znalezisko zgłasza się jako zadanie zwykłego typu, nie jako epik ani podzadanie',
  // ---- tests (e2e): storage nodes, where recordings are kept over SSH ----
  'Storage node': 'węzeł przechowywania',
  'The host is a name or an address, such as storage-1.example.com': 'Host to nazwa albo adres, np. storage-1.example.com',
  'The port is a number from 1 to 65535': 'Port to liczba od 1 do 65535',
  'A storage node needs a name, a host, a user and a folder': 'Węzeł przechowywania potrzebuje nazwy, hosta, użytkownika i folderu',
  'The folder is an absolute path on the node, such as /srv/recordings': 'Folder to ścieżka bezwzględna na węźle, np. /srv/recordings',
  "Confirm the node's host key: probe the node and confirm the fingerprint it shows":
    'Potwierdź klucz hosta węzła: sprawdź węzeł i potwierdź odcisk klucza, który pokazuje',
  'The reserve is a number of bytes, 0 or more': 'Rezerwa to liczba bajtów, 0 lub więcej',
  'This private key has a passphrase; paste one without': 'Ten klucz prywatny ma hasło; wklej klucz bez hasła',
  'This private key cannot be read; paste it in OpenSSH form': 'Nie można odczytać tego klucza prywatnego; wklej go w formacie OpenSSH',
  'Recordings are still kept on this storage node; switch it off instead, so that it takes no new ones':
    'Na tym węźle wciąż są nagrania; zamiast tego go wyłącz, by nie przyjmował nowych',
  'Files on this storage node still wait to be removed; delete it once they are gone':
    'Pliki na tym węźle wciąż czekają na usunięcie; usuń węzeł, gdy znikną',
  // ---- The step library of a project (TEAM-84) ----
  'This run is no exploration: the library takes the steps of an exploration': 'Ten przebieg nie jest eksploracją: do biblioteki trafiają kroki eksploracji',
  'Pick at least one step to save to the library': 'Wybierz co najmniej jeden krok do zapisania w bibliotece',
  'A step needs a title': 'Krok potrzebuje tytułu',
  'A step needs an instruction': 'Krok potrzebuje polecenia',
  'The title of a step is one line of plain text': 'Tytuł kroku to jeden wiersz zwykłego tekstu',
  'The instruction of a step is plain text': 'Polecenie kroku to zwykły tekst',
  'Pick the step of the library to use or to merge into': 'Wybierz krok z biblioteki, którego chcesz użyć albo z którym chcesz scalić',
  'That step is not in the library of this project': 'Tego kroku nie ma w bibliotece tego projektu',
  'Merging into a step needs the merged title and instruction': 'Scalenie z krokiem wymaga scalonego tytułu i polecenia',
  'Only a step that passed is saved to the library': 'Do biblioteki można zapisać tylko krok, który się udał',
  'The login step cannot be deleted; its text can be changed': 'Kroku logowania nie można usunąć; można zmienić jego tekst',
  'The upload step cannot be deleted; its text can be changed': 'Kroku wczytania pliku nie można usunąć; można zmienić jego tekst',
  Step: 'krok',
  // Test files of a project and the upload step (TEAM-89).
  'A test file needs a name: send it percent-encoded in the x-filename header': 'Plik testowy potrzebuje nazwy: wyślij ją zakodowaną procentowo w nagłówku x-filename',
  'The name of a test file cannot start with a dot: the runner refuses hidden files': 'Nazwa pliku testowego nie może zaczynać się od kropki: runner odrzuca ukryte pliki',
  'The name of a test file is a plain file name: no /, \\, .. or control characters': 'Nazwa pliku testowego to zwykła nazwa pliku: bez /, \\, .. ani znaków sterujących',
  'A test file can be at most 25 MB': 'Plik testowy może mieć najwyżej 25 MB',
  "A scenario's run that has not ended yet needs this test file: wait until it ends, or cancel it, before deleting the file":
    'Ten plik testowy jest potrzebny uruchomieniu scenariusza, które jeszcze się nie zakończyło: poczekaj, aż się zakończy, albo je anuluj, zanim usuniesz plik',
  'Test file': 'plik testowy',
  'That runner is from an older desktop app or runner: it cannot hand a scenario the test files its upload steps use. Update it, or leave the job to any runner that fits':
    'Ten runner pochodzi ze starszej aplikacji desktopowej albo starszego runnera: nie przekaże scenariuszowi plików testowych, których używają jego kroki wczytania pliku. Zaktualizuj go albo zostaw zadanie dowolnemu pasującemu runnerowi',
  // The expected result of a scenario (TEAM-89): what is refused, and why a run's file was not compared.
  "The expected file of a scenario is one of the project's test files: pick one of them, or none":
    'Plik oczekiwany scenariusza musi być jednym z plików testowych projektu: wybierz któryś z nich albo żaden',
  "The expected file of this scenario is not among the project's test files: pick another": 'Pliku oczekiwanego tego scenariusza nie ma wśród plików testowych projektu: wybierz inny',
  'The run ended without a report, so there is no downloaded file to compare': 'Przebieg zakończył się bez raportu, więc nie ma pobranego pliku do porównania',
  'The app downloaded no file in the run': 'Aplikacja nie pobrała w tym przebiegu żadnego pliku',
  'The file the app downloaded did not reach team-hub, so it was not compared': 'Plik pobrany przez aplikację nie dotarł do team-hub, więc nie został porównany',
  'The downloaded file is no longer kept, so it was not compared': 'Pobrany plik nie jest już przechowywany, więc nie został porównany',
  'The expected file was deleted, so nothing was compared': 'Plik oczekiwany został usunięty, więc nic nie zostało porównane',
  'The files could not be compared: reading one of them failed': 'Nie udało się porównać plików: odczyt jednego z nich się nie powiódł',
  'The files could not be compared: the comparison could not be started': 'Nie udało się porównać plików: nie dało się uruchomić porównania',
  'The comparison of the files did not finish: the server stopped while it compared them': 'Porównanie plików nie dobiegło końca: serwer zatrzymał się w jego trakcie',
  "A scenario run's result is still being compared with this test file: try again in a moment":
    'Wynik przebiegu scenariusza jest jeszcze porównywany z tym plikiem testowym: spróbuj ponownie za chwilę',
  // What differs between the downloaded file and the expected one (compare.rs).
  'another format': 'inny format',
  'e2e may have masked secrets in the downloaded text file': 'e2e mógł zamaskować sekrety w pobranym pliku tekstowym',
  'the PDF is encrypted': 'PDF jest zaszyfrowany',
  'the ZIP files unpack to more than 500 MB': 'pliki ZIP po rozpakowaniu zajmują ponad 500 MB',
  'ZIP files are nested more than 3 deep': 'pliki ZIP są zagnieżdżone głębiej niż na 3 poziomy',
  'the pages of the PDF files decode to more than 500 MB': 'strony plików PDF po zdekodowaniu zajmują ponad 500 MB',
  'the images and forms of the PDF files decode to more than 500 MB': 'obrazy i formularze plików PDF po zdekodowaniu zajmują ponad 500 MB',
  'the pages of the PDF files name more than a million images and forms': 'strony plików PDF wskazują ponad milion obrazów i formularzy',
  'the fonts the pages of the PDF files name have more than 20 million entries': 'czcionki wskazywane przez strony plików PDF mają ponad 20 milionów wpisów',
  // Scenarios composed of the library's steps (TEAM-84).
  'A scenario needs a name': 'Scenariusz potrzebuje nazwy',
  'The name of a scenario is one line of plain text': 'Nazwa scenariusza to jeden wiersz zwykłego tekstu',
  'The description of a scenario is plain text': 'Opis scenariusza to zwykły tekst',
  'That runner is from an older desktop app or runner: it cannot run a scenario composed in team-hub. Update it, or leave the job to any runner that fits':
    'Ten runner pochodzi ze starszej aplikacji desktopowej albo starszego runnera: nie uruchomi scenariusza złożonego w team-hub. Zaktualizuj go albo zostaw zadanie dowolnemu pasującemu runnerowi',
  Scenario: 'scenariusz',
  // ---- Scenarios from an exploration (TEAM-30) ----
  'Tests made from an exploration are started from its report, with the steps and findings they are made of':
    'Testy z eksploracji uruchamia się z jej raportu, wybierając kroki i znaleziska, z których powstają',
  'This run is no exploration: tests are made from the steps and findings of an exploration':
    'Ten przebieg nie jest eksploracją: testy powstają z kroków i znalezisk eksploracji',
  'Pick at least one step or finding to make a test of': 'Wybierz co najmniej jeden krok albo jedno znalezisko, z którego powstanie test',
  'The folder is a folder inside the suite, such as tests or modules/clients': 'Folder musi leżeć wewnątrz zestawu, na przykład tests albo modules/clients',
  'The folder of the tests cannot be a hidden one, such as .e2e': 'Folder testów nie może być ukryty, jak .e2e',
  'No folder of the tests can start with -': 'Żaden folder testów nie może zaczynać się od -',
  'That runner is from an older desktop app or runner: it cannot verify tests made from an exploration. Update it, or leave the job to any runner that fits':
    'Ten runner pochodzi ze starszej aplikacji desktopowej albo starszego runnera: nie sprawdzi testów z eksploracji. Zaktualizuj go albo zostaw zadanie dowolnemu pasującemu runnerowi',
  // An app with no e2e suite in its repository, or with no repository (TEAM-24).
  'That runner is from an older desktop app or runner: it cannot test this project without an e2e suite in its repository. Update it, or leave the job to any runner that fits':
    'Ten runner pochodzi ze starszej aplikacji desktopowej albo starszego runnera: nie przetestuje tego projektu bez zestawu e2e w repozytorium. Zaktualizuj go albo zostaw zadanie dowolnemu pasującemu runnerowi',
  "team-hub's own suite goes into the folder its job was handed, and the runner named another":
    'Własny zestaw team-hub trafia do folderu wskazanego w zadaniu, a runner podał inny',
  "Tests made from an exploration go to the project's repository as a pull request, and this project has none: a project administrator sets it in Project settings → Tests, or connects one in Project settings → Code":
    'Testy z eksploracji trafiają do repozytorium projektu jako pull request, a ten projekt go nie ma: administrator projektu ustawia je w Ustawienia projektu → Testy albo podłącza w Ustawienia projektu → Kod',
  'This job was made from an exploration that has since been deleted': 'To zadanie powstało z eksploracji, która została już usunięta',
  'Only a job that verifies tests made from an exploration sends their report here': 'Tutaj raport wysyła tylko zadanie, które sprawdza testy z eksploracji',
  'The suite of the tests is a folder of the repository that is not hidden': 'Zestaw testów to folder repozytorium, który nie jest ukryty',
  'the runner finished without sending the report of the tests it verified': 'runner zakończył pracę, nie przysyłając raportu ze sprawdzonych testów',
  // ---- Runs of scenarios composed in team-hub of the library's steps (TEAM-84) ----
  'A scenario needs at least one step to run': 'Scenariusz potrzebuje co najmniej jednego kroku, żeby go uruchomić',
  'This project has no app to run a scenario on: a project administrator sets its address in Project settings → Tests (App to explore)':
    'Ten projekt nie ma aplikacji, na której można uruchomić scenariusz: administrator projektu ustawia jej adres w Ustawienia projektu → Testy (Aplikacja do eksplorowania)',
  'The organization has no model key for explorations in Settings → AI agents, so a scenario cannot run: its steps are agent steps, which need a model':
    'Organizacja nie ma klucza do modelu dla eksploracji w Ustawienia → Agenci AI, więc scenariusza nie da się uruchomić: jego kroki wykonuje agent, który potrzebuje modelu',
  "The organization has spent this month's budget for the model, so a scenario cannot run: an owner raises the monthly cap in Settings → AI agents":
    'Organizacja wydała już tegomiesięczny budżet na model, więc scenariusza nie da się uruchomić: właściciel podnosi miesięczny limit w Ustawienia → Agenci AI',
  "The test of this scenario's run is gone, so there is nothing to run: start the scenario again":
    'Test tego uruchomienia scenariusza zniknął, więc nie ma czego uruchomić: uruchom scenariusz jeszcze raz',
  'A scenario is run from the scenario itself, with the steps it is made of': 'Scenariusz uruchamia się z samego scenariusza, z krokami, z których się składa',
  "the runner finished without sending the report of the scenario's run": 'runner zakończył pracę, nie przysyłając raportu z uruchomienia scenariusza',
  'The test of a scenario run in team-hub is no test of the suite and verifies no issue':
    'Test scenariusza uruchomionego w team-hub nie jest testem zestawu i nie weryfikuje żadnego zgłoszenia',
  // What the runner says when it cannot run a scenario (apps/desktop/core).
  "A scenario composed in team-hub runs in team-hub's own suite, and the job came without it. Update team-hub.":
    'Scenariusz złożony w team-hub uruchamia się we własnym zestawie team-hub, a zadanie przyszło bez niego. Zaktualizuj team-hub.',
  "The run did not include it: its folder may be outside the suite's test files, or a setup test it needs failed":
    'Przebieg go nie objął: jego folder może leżeć poza plikami testów zestawu albo nie przeszedł potrzebny mu test przygotowawczy',
  'It passed, so it does not reproduce the finding': 'Przeszedł, więc nie odtwarza znaleziska',
  'It was skipped': 'Został pominięty',
  'It passed only on a retry': 'Przeszedł dopiero przy ponownej próbie',
  'No test was verified, so no pull request was opened': 'Żaden test nie przeszedł weryfikacji, więc nie otwarto pull requesta',
  'The runner did not say which commit it verified the tests on, so no pull request was opened':
    'Runner nie podał, na którym commicie sprawdził testy, więc nie otwarto pull requesta',
  "The runner named no commit's full id as the one it verified the tests on, so no pull request was opened":
    'Runner nie podał pełnego identyfikatora commita, na którym sprawdził testy, więc nie otwarto pull requesta',
  'The runner did not say which suite it verified the tests in, so no pull request was opened':
    'Runner nie podał, w którym zestawie sprawdził testy, więc nie otwarto pull requesta',
  'The server stopped while it was opening the pull request: look for its branch in the repository before you start again':
    'Serwer zatrzymał się w trakcie otwierania pull requesta: zanim zaczniesz od nowa, poszukaj jego gałęzi w repozytorium',
  // TEAM-63: a pull request opened again; why a test or a job of the runner failed (apps/desktop/core).
  'Only a pull request that failed to open can be opened again': 'Ponownie można otworzyć tylko pull request, którego nie udało się otworzyć',
  'The pull request may have been opened already: look for its branch in the repository, and make the scenarios again if it is not there':
    'Pull request mógł już zostać otwarty: poszukaj jego gałęzi w repozytorium, a jeśli jej nie ma, utwórz scenariusze ponownie',
  'It did not pass, and no reason was given': 'Nie przeszedł, a powodu nie podano',
  'The run lost its signed-in session, a problem of the run and not of the test: verify it again':
    'Przebieg stracił sesję zalogowanego użytkownika, to problem przebiegu, a nie testu: zweryfikuj go ponownie',
  'Every test of this job has its verdict: there is nothing left to verify': 'Każdy test tego zadania ma już werdykt: nie ma czego weryfikować',
  'The report of this batch of tests has arrived already': 'Raport tej partii testów już dotarł',
  'A batch of tests is verified in the suite the batches before it were verified in, and the runner named another':
    'Partia testów jest weryfikowana w tym samym zestawie testów co poprzednie partie, a runner podał inny',
  'It failed, but not by an assertion, so not on the finding, and no reason was given': 'Nie przeszedł, ale nie na asercji, więc nie na znalezisku, a powodu nie podano',
  'a signal': 'przerwane sygnałem',
  // What the runner says when it cannot verify the tests (apps/desktop/core).
  'The job names no tests to verify.': 'Zadanie nie wskazuje żadnych testów do sprawdzenia.',
  'A pull request of files needs at least one file': 'Pull request z plikami potrzebuje co najmniej jednego pliku',
  'GitHub did not say which tree the commit has': 'GitHub nie podał, jakie drzewo ma commit',
  'GitHub did not say which tree it made': 'GitHub nie podał, jakie drzewo utworzył',
  'GitHub did not say which commit it made': 'GitHub nie podał, jaki commit utworzył',
  'The address of the app': 'adres aplikacji',
  'The address of the app starts with http:// or https://, for example https://staging.example.com':
    'Adres aplikacji zaczyna się od http:// albo https://, na przykład https://staging.example.com',
  'The address of the app ends with its path: leave out what starts with ? or #': 'Adres aplikacji kończy się na ścieżce: pomiń część od znaku ? albo #',
  'A test runner opens http:// only on its own computer (http://localhost): enter the address of the app that starts with https://':
    'Runner testów otwiera http:// tylko na własnym komputerze (http://localhost): podaj adres aplikacji, który zaczyna się od https://',
  "A test runner cannot open the address of this project's app: it has to start with https://, or be one of the runner's own computer (http://localhost), without ? or #. A project administrator changes it in Project settings → Tests (App to explore)":
    'Runner testów nie otworzy adresu aplikacji tego projektu: adres musi zaczynać się od https:// albo wskazywać komputer runnera (http://localhost), bez ? i #. Administrator projektu zmienia go w Ustawieniach projektu → Testy (Aplikacja do eksplorowania)',
  "The address of the app cannot hold a user name or password: keep those in the project's secrets":
    'Adres aplikacji nie może zawierać nazwy użytkownika ani hasła: trzymaj je w sekretach projektu',
  'the runner could not run the suite': 'runnerowi nie udało się uruchomić testów',
  '"path" is the artifact\'s path as the report names it: relative, with / between its parts, and no ..':
    'Pole "path" to ścieżka pliku taka, jak podaje ją raport: względna, z / między częściami i bez ..',
  'Write the repository as owner/name, for example acme/shop': 'Podaj repozytorium jako właściciel/nazwa, na przykład acme/shop',
  'The ref': 'gałąź, tag albo commit',
  'The directory': 'katalog',
  'The install command': 'polecenie instalacji',
  'The run arguments': 'argumenty uruchomienia',
  'The ref is a branch, a tag or a commit, without spaces': 'Podaj gałąź, tag albo commit, bez spacji',
  'The directory is a path inside the repository, such as e2e or apps/web': 'Katalog to ścieżka wewnątrz repozytorium, na przykład e2e albo apps/web',
  'The video mode is one of: on, retain-on-failure, on-first-retry, off': 'Tryb wideo to jeden z: on, retain-on-failure, on-first-retry, off',
  'The trace mode is one of: on, retain-on-failure, off': 'Tryb śladu to jeden z: on, retain-on-failure, off',
  'The unit is "points" or "issues"': 'Jednostka to "points" albo "issues"',
  '"project" is required': 'Pole "project" jest wymagane',
  'The start date is after the due date': 'Data rozpoczęcia jest późniejsza niż termin',

  // ---- the schedule ----
  'Scheduled task': 'czynność harmonogramu',
  'The task needs a name': 'Czynność musi mieć nazwę',
  'That kind of task is not available in this project; its module may be switched off': 'Ten rodzaj czynności nie jest dostępny w tym projekcie; jego moduł może być wyłączony',
  'The task is already running': 'Ta czynność już trwa',
  'This task cannot run: the module it belongs to is switched off': 'Tej czynności nie da się uruchomić: moduł, do którego należy, jest wyłączony',
  "The task's module broke while starting it; the server's log has the details": 'Moduł tej czynności zawiódł przy jej uruchamianiu; szczegóły są w logu serwera',
  'It was still running after six hours and was given up on': 'Po sześciu godzinach nadal trwała, więc uznano ją za nieudaną',
  'The server stopped while the task was starting': 'Serwer zatrzymał się w trakcie uruchamiania czynności',
  'The server could not start the task; try again': 'Serwer nie zdołał uruchomić czynności; spróbuj ponownie',
  'The morning run has to come before the afternoon one': 'Poranne uruchomienie musi wypadać przed popołudniowym',
  morning: 'rano',
  afternoon: 'po pracy',

  // ---- the schedule: what agents can run, its form and what it reports ----
  'Run an agent on issues': 'Uruchom agenta na zadaniach',
  'Starts an agent run on each issue a query finds in this project. An issue that already has an unfinished run of the same kind is left alone.':
    'Tworzy zlecenie dla agenta na każdym zadaniu, które zapytanie znajdzie w tym projekcie. Zadanie, które ma już niezakończone zlecenie tego samego rodzaju, zostaje pominięte.',
  Query: 'Zapytanie',
  'Which issues, in the query language. Only issues of this project are looked at.': 'Które zadania, zapisane w języku zapytań. Pod uwagę brane są tylko zadania tego projektu.',
  Limit: 'Limit',
  'How many issues at most, from 1 to 20: the first ones the query finds.': 'Ile zadań najwyżej, od 1 do 20: pierwsze, które znajdzie zapytanie.',
  'What the agent does': 'Co robi agent',
  'Refine description': 'Dopracuj opis',
  'Break down into subtasks': 'Rozbij na podzadania',
  Summarise: 'Podsumuj',
  Triage: 'Wstępna ocena',
  'Implement in code': 'Implementacja w kodzie',
  'Review the pull request': 'Przegląd pull requesta',
  'Custom task': 'Własne polecenie',
  Instructions: 'Wskazówki',
  'Extra guidance for the agent, the same for every issue.': 'Dodatkowe wskazówki dla agenta, takie same dla każdego zadania.',
  'Code repository': 'Repozytorium kodu',
  'For work in code. Empty: the runner chooses.': 'Do pracy w kodzie. Puste: wybiera runner.',
  'Any runner of the project may take the runs': 'Zlecenia może podjąć dowolny runner projektu',
  'Otherwise only the runners of the person the task runs as.': 'W przeciwnym razie tylko runnery osoby, jako która działa czynność.',
  'Choose what the agent does': 'Wybierz, co ma zrobić agent',
  'The task needs a query that finds its issues': 'Czynność potrzebuje zapytania, które znajdzie jej zadania',
  'Nothing matched': 'Nic nie pasowało',
  'Run the test suite': 'Uruchom testy',
  "Runs the project's e2e suite on a runner, with the repository and the settings from Project settings → Tests, and keeps the recording of the session.": 'Uruchamia testy e2e projektu na runnerze, z repozytorium i ustawieniami z Ustawienia projektu → Testy, i zachowuje nagranie sesji.',
  'Branch, tag or commit': 'Gałąź, tag albo commit',
  "Leave empty for the one in the project's test settings.": 'Zostaw puste, żeby użyć tej z ustawień testów projektu.',
  'Only these tests': 'Tylko te testy',
  'Test files, or a pattern for test names. Leave empty for the whole suite.': 'Pliki testów albo wzorzec nazw testów. Zostaw puste, żeby uruchomić wszystkie.',
  Recording: 'Nagrywanie',
  "As in the project's test settings": 'Jak w ustawieniach testów projektu',
  'Record every test': 'Nagrywaj każdy test',
  'Keep recordings of failed tests': 'Zachowaj nagrania nieudanych testów',
  'Record the first retry': 'Nagraj pierwszą ponowną próbę',
  'No recording': 'Bez nagrywania',
  Runner: 'Runner',
  'The id of the runner that carries it out, as the Runners page shows it. Leave empty for any runner that fits.': 'Identyfikator runnera, który ma je wykonać, taki jak na stronie Runnery. Zostaw puste, żeby wziął je dowolny pasujący runner.',
  'The suite ran': 'Testy zostały uruchomione',
  'The test job was cancelled': 'Uruchomienie testów zostało anulowane',
  'The test job failed': 'Uruchomienie testów nie powiodło się',
  // Explorations and scenario runs on the schedule (TEAM-26).
  'That kind of task has no such field to choose from': 'Ten rodzaj czynności nie ma takiego pola do wyboru',
  'Explore the app': 'Eksploruj aplikację',
  'An AI agent explores the app at the project\'s address toward a goal on a runner, as "Explore the app" on the Tests page does, and reports what it found.':
    'Agent AI eksploruje na runnerze aplikację pod adresem projektu zgodnie z celem, tak jak „Eksploruj aplikację” na stronie Testy, i raportuje, co znalazł.',
  Goal: 'Cel',
  'What to explore and how, in a sentence or a few. Never write a password into it: the model reads it and the job list shows it.':
    'Co i jak eksplorować, w jednym lub kilku zdaniach. Nigdy nie wpisuj tu hasła: model je przeczyta, a lista zadań je pokaże.',
  'Start signed in as': 'Zacznij zalogowany jako',
  "One of the project's test accounts: its setup test signs in first.": 'Jedno z kont testowych projektu: najpierw loguje się jego test przygotowawczy.',
  'The project has no test accounts: a project administrator adds them in Project settings → Tests.':
    'Projekt nie ma kont testowych: administrator projektu dodaje je w Ustawienia projektu → Testy.',
  'No sign-in': 'bez logowania',
  Model: 'Model',
  "One of the models of the organization's provider, with its key, as an owner set it in Settings → AI agents. A model the suite sets itself is used instead.":
    'Jeden z modeli dostawcy organizacji, z jej kluczem, tak jak ustawił je właściciel w Ustawienia → Agenci AI. Model ustawiony przez same testy ma pierwszeństwo.',
  "The provider's default": 'Domyślny model dostawcy',
  // The next exploration starts with what earlier runs left (TEAM-29).
  'Without knowledge from earlier runs': 'Bez wiedzy z poprzednich przebiegów',
  "Otherwise the agent starts with the titles of the project's library steps and the findings earlier explorations reported, so that it does not work them out or report them again.":
    'W przeciwnym razie agent zaczyna, znając tytuły kroków z biblioteki projektu i znaleziska wcześniejszych eksploracji, żeby nie szukał tych ścieżek od nowa ani nie zgłaszał tych samych znalezisk ponownie.',
  'Run a scenario': 'Uruchom scenariusz',
  'Runs one of the project\'s scenarios on a runner, with the latest version of each of its steps, as "Run the scenario" does, and keeps the result of each step.':
    'Uruchamia na runnerze jeden ze scenariuszy projektu, z najnowszą wersją każdego kroku, tak jak „Uruchom scenariusz”, i zachowuje wynik każdego kroku.',
  'Scenario to run': 'Scenariusz do uruchomienia',
  "One of the scenarios of the project's step library.": 'Jeden ze scenariuszy z biblioteki kroków projektu.',
  'The project has no scenarios yet: add one in Tests → Scenarios from steps.': 'Projekt nie ma jeszcze scenariuszy: dodaj je w Testy → Scenariusze z kroków.',
  "The task names no scenario: edit it and pick one of the project's scenarios": 'Czynność nie wskazuje scenariusza: edytuj ją i wybierz jeden ze scenariuszy projektu',
  'Exploration queued for a runner': 'Eksploracja czeka w kolejce na runner',
  'The exploration was cancelled': 'Eksploracja została anulowana',
  'The exploration failed': 'Eksploracja nie powiodła się',
  'The exploration ended without a report': 'Eksploracja zakończyła się bez raportu',
  'The exploration found nothing to report': 'Eksploracja nie znalazła niczego do zgłoszenia',
  "The scenario's run was cancelled": 'Uruchomienie scenariusza zostało anulowane',
  "The scenario's run failed": 'Uruchomienie scenariusza nie powiodło się',

  // ---- automation rules ----
  'The rule needs a name': 'Reguła musi mieć nazwę',
  'The rule needs a trigger': 'Wybierz, co uruchamia regułę',
  'The rule needs at least one action': 'Reguła musi mieć co najmniej jedną akcję',
  'Choose at least one field for the rule to wait for': 'Wybierz co najmniej jedno pole, na którego zmianę czeka reguła',
  'A rule can set each thing only once': 'Reguła może ustawić każdą rzecz tylko raz',
  'Name at least one label': 'Podaj co najmniej jedną etykietę',
  'The server could not finish this run': 'Serwer nie mógł dokończyć tego uruchomienia',
  'It failed five times in a row': 'Nie udała się pięć razy z rzędu',
  'Whoever last saved this rule can no longer change issues in this project; save it again to run it with your access':
    'Osoba, która ostatnio zapisała tę regułę, nie może już zmieniać zadań w tym projekcie; zapisz ją ponownie, aby działała z Twoimi uprawnieniami',
};

export const patterns: Record<string, string> = {
  // ---- the limits of a project's files, and the organization's quota with its numbers ----
  '{what} is a number of bytes from 0 to 1 PB': '{t:what} to liczba bajtów od 0 do 1 PB',
  'An artifact can be at most {size}: the limit per file': 'Jeden plik może mieć najwyżej {size}: limit na plik',
  'The artifacts of one run can take at most {size} together: the limit per run': 'Pliki jednego przebiegu mogą zajmować razem najwyżej {size}: limit na przebieg',
  "Project {project} has used up its storage limit of {quota} ({used} used). Delete files it no longer needs, or ask the instance's operator for more room":
    'Projekt {project} wyczerpał swój limit miejsca ({quota}, zajęte: {used}). Usuń pliki, których już nie potrzebuje, albo poproś operatora instancji o więcej miejsca',
  "This organization's files have used up its storage quota of {quota} ({used} used). Delete files it no longer needs, or ask the instance's operator for more room":
    'Pliki tej organizacji wyczerpały jej limit miejsca ({quota}, zajęte: {used}). Usuń pliki, których już nie potrzebuje, albo poproś operatora instancji o więcej miejsca',
  // ---- limits set by the instance's administrator ----
  '{what} is a whole number from {min} to {max}': '{t:what}: liczba całkowita od {min} do {max}',
  'This organization has reached its limit of people ({limit}), set by the administrator of this instance. Its owner can deactivate somebody who has left, or ask the administrator to raise the limit':
    'Ta organizacja osiągnęła limit osób ({limit}), ustawiony przez administratora tej instancji. Jej właściciel może dezaktywować osobę, która odeszła, albo poprosić administratora o większy limit',
  'This organization has reached its limit of projects ({limit}), archived ones included, set by the administrator of this instance. Its owner can delete a project it no longer needs, or ask the administrator to raise the limit':
    'Ta organizacja osiągnęła limit projektów ({limit}), licząc też zarchiwizowane, ustawiony przez administratora tej instancji. Jej właściciel może usunąć projekt, którego już nie potrzebuje, albo poprosić administratora o większy limit',
  '{id} is not a provider the server can ask': '{id} nie jest dostawcą, o którego serwer może pytać',
  '{model} is not one of the models of {provider}': '{model} nie jest jednym z modeli dostawcy {provider}',
  'The administrator of this instance does not allow {provider} in this organization': 'Administrator tej instancji nie zezwala w tej organizacji na dostawcę {provider}',
  'The administrator of this instance does not allow the model {model} of {provider} in this organization':
    'Administrator tej instancji nie zezwala w tej organizacji na model {model} dostawcy {provider}',
  'The monthly cap cannot be above {ceiling} US dollars, the ceiling the administrator of this instance set':
    'Miesięczny limit nie może przekraczać {ceiling} USD, pułapu ustawionego przez administratora tej instancji',
  'The administrator of this instance set a ceiling of {ceiling} US dollars a month, so the cap cannot be removed':
    'Administrator tej instancji ustawił pułap {ceiling} USD miesięcznie, więc limitu nie można usunąć',
  // ---- engines and providers of runs (TEAM-33) ----
  'The {engine} engine does not work with {provider}': 'Silnik {engine} nie działa z dostawcą {provider}',
  'That runner does not announce the {engine} engine with {provider}': 'Ten runner nie ogłasza silnika {engine} z dostawcą {provider}',
  // ---- Codex on the person's own sign-in (TEAM-100) ----
  'The {engine} engine runs only on your own desktop app, with your own sign-in': 'Silnik {engine} działa tylko w Twojej aplikacji desktopowej, na Twoim własnym logowaniu',
  // ---- defaults for runs in code (TEAM-39) ----
  '{model} is not a model the {engine} engine can use with {provider}': '{model} nie jest modelem, którego silnik {engine} może użyć u dostawcy {provider}',
  // ---- a model key per provider (TEAM-34) ----
  'A shared runner works with your own model key; add your {provider} API key in Settings → My keys first':
    'Wspólny runner pracuje na Twoim własnym kluczu modelu; najpierw dodaj swój klucz API {provider} w Ustawienia → Moje klucze',
  'This run is for the {engine} engine with {provider}; an MCP client takes only runs for Claude Code with Anthropic':
    'Ten run jest dla silnika {engine} z dostawcą {provider}; klient MCP bierze tylko runy dla Claude Code z Anthropic',
  // ---- requests to join an organization ----
  '{name} asks to join the organization': '{t:name} prosi o dołączenie do organizacji',
  'Your request to join {organization} was accepted': 'Twoja prośba o dołączenie do organizacji „{organization}” została przyjęta',
  'Your request to join {organization} was declined': 'Twoja prośba o dołączenie do organizacji „{organization}” została odrzucona',
  'No mail is sent about "{kind}"': 'Nie wysyłamy maili o „{kind}”',
  'GitHub will not merge it: {said}': 'GitHub go nie scali: {t:said}',
  'GitHub answered {status} to the merge: {said}': 'GitHub odpowiedział kodem {status} na scalanie: {t:said}',
  'Your GitHub account {login} cannot see {repo}; ask for access to it on GitHub':
    'Twoje konto GitHub {login} nie widzi repozytorium {repo}; poproś o dostęp do niego na GitHubie',
  'GitHub does not let your account {login} do that in {repo}: {said}': 'GitHub nie pozwala Twojemu kontu {login} zrobić tego w {repo}: {t:said}',
  'GitHub refused it: {said}': 'GitHub tego nie przyjął: {t:said}',
  'GitHub could not take it ({status}): {said}': 'GitHub nie mógł tego przyjąć ({status}): {t:said}',
  // ---- git access a runner is given with its work ----
  'No GitHub App installation reaches {repo} in this project, so the runner gets no git access for this run; connect the repository through the GitHub App, then start the run again':
    'Żadna instalacja aplikacji GitHub nie sięga do {repo} w tym projekcie, więc runner nie dostaje dostępu do gita dla tego uruchomienia; połącz repozytorium przez aplikację GitHub i uruchom ponownie',
  'No GitHub App installation reaches {repo} in this project, so the runner gets nothing to clone it with; connect the repository through the GitHub App, then run the tests again':
    'Żadna instalacja aplikacji GitHub nie sięga do {repo} w tym projekcie, więc runner nie ma czym go sklonować; połącz repozytorium przez aplikację GitHub i uruchom testy ponownie',
  "No GitHub App installation of the organization reaches {repo} in this project, so a shared runner gets nothing to clone it with; connect the repository in the project's GitHub settings, or leave the field empty":
    'Żadna instalacja aplikacji GitHub organizacji nie sięga do {repo} w tym projekcie, więc wspólny runner nie ma czym go sklonować; połącz repozytorium w ustawieniach GitHub projektu albo zostaw pole puste',
  "{repo} is connected to this project, but no GitHub App installation of the organization reaches it, so a shared runner gets nothing to clone it with; install the organization's GitHub App on the repository, or lift the installation's suspension":
    'Repozytorium {repo} jest podłączone do tego projektu, ale żadna instalacja aplikacji GitHub organizacji do niego nie sięga, więc wspólny runner nie ma czym go sklonować; zainstaluj aplikację GitHub organizacji na tym repozytorium albo cofnij zawieszenie instalacji',
  '{repo} is not connected to this project through the GitHub App, so its branches cannot be listed':
    'Repozytorium {repo} nie jest połączone z tym projektem przez aplikację GitHub, więc nie można pobrać listy jego branchy',
  'GitHub answered {status} when the grant was revoked': 'GitHub odpowiedział kodem {status} przy cofaniu autoryzacji',
  'Only an owner of the GitHub organization {login} can connect its installation':
    'Instalację może podłączyć tylko właściciel organizacji {login} na GitHubie',
  'GitHub does not tell TeamHub who owns {login} ({message}). The GitHub App needs the organization permission Members (read), accepted on this installation; the organization may also have blocked the app, or ask for a SAML single sign-on session when you authorize it':
    'GitHub nie mówi TeamHubowi, kto jest właścicielem {login} ({t:message}). Aplikacja GitHub potrzebuje uprawnienia organizacji Members (read), zaakceptowanego w tej instalacji; organizacja mogła też zablokować aplikację albo wymagać sesji logowania jednokrotnego SAML przy jej autoryzacji',
  'You authorized TeamHub on GitHub as {login}, which is not the GitHub account linked in your profile; sign in to GitHub with that one and connect again':
    'Autoryzowano TeamHub na GitHubie jako {login}, a to nie jest konto GitHub połączone w Twoim profilu; zaloguj się na GitHubie tym kontem i połącz ponownie',
  'GitHub answered {status} when asked who owns {login}': 'GitHub odpowiedział kodem {status} na pytanie, kto jest właścicielem {login}',
  'The installation is on the GitHub account {login}; only that account can connect it':
    'Instalacja jest na koncie GitHub {login}; podłączyć ją może tylko to konto',
  "GitHub's rate limit is used up until {at} UTC; team-hub waits for it": 'Limit zapytań do GitHuba jest wyczerpany do {at} UTC; team-hub czeka na jego odnowienie',
  // ---- with a thing's name in them ----
  '{what} not found': 'Nie znaleziono: {t:what}',
  '{what} needs a name of 1 to 60 characters': 'Nazwa musi mieć od 1 do 60 znaków ({t:what})',
  'That {what} does not belong to this project': 'Ten element nie należy do tego projektu: {t:what}',
  'There is no {what} called "{name}"': 'Nie ma takiej nazwy: „{name}” ({t:what})',
  '{what} is empty': 'Puste pole: {t:what}',
  'That is not a valid {what}': 'Nieprawidłowa wartość: {t:what}',
  'Unknown {what} "{given}" ({valid})': 'Nieznana wartość „{given}” ({t:what}; {t:valid})',
  'valid: {list}': 'dozwolone: {list}',

  // ---- an error about one issue of several, and what an agent's requester is told ----
  '{key}: {text}': '{key}: {t:text}',

  // ---- notifications ----
  '{key} was assigned to you: {summary}': 'Przypisano Ci {key}: {summary}',
  'You were mentioned in {key}: {summary}': 'Wspomniano o Tobie w {key}: {summary}',
  '{author} mentioned you in {key}: {text}': '{t:author} wspomina o Tobie w {key}: {text}',
  '{author} commented on {key}: {text}': '{t:author} komentuje {key}: {text}',
  '{key} moved to {status}: {summary}': 'Zmiana statusu {key} na „{status}”: {summary}',
  'the agent finished: {outcome}': 'agent zakończył pracę: {t:outcome}',
  'the agent asks: {question}': 'agent pyta: {question}',
  'the agent proposes {what}': 'propozycja agenta: {t:what}',

  // ---- automation rules ----
  'A project has at most {max} rules': 'Projekt może mieć najwyżej {max} reguł',
  'The condition cannot be understood at character {position}: {problem}': 'Warunek jest niezrozumiały od znaku {position}: {t:problem}',
  'The automation rule "{name}" was switched off: {reason}': 'Reguła automatyzacji „{name}” została wyłączona: {t:reason}',

  // ---- issues, projects, sprints ----
  'Enable the "{module}" module first': 'Najpierw włącz moduł „{module}”',
  'The "{module}" module depends on this one': 'Od tego modułu zależy moduł „{module}”',
  'There is no module "{module}"': 'Nie ma modułu „{module}”',
  'The "{module}" module is switched off in this project': 'Moduł „{module}” jest wyłączony w tym projekcie',
  'The "{module}" module has nothing to set on an issue': 'Moduł „{module}” nie ma nic do ustawienia w zadaniu',
  '"{text}" is not a date (expected YYYY-MM-DD)': '„{text}” nie jest datą (oczekiwany format: RRRR-MM-DD)',
  'The summary is longer than {max} characters': 'Tytuł ma więcej niż {max} znaków',
  '{key} does not exist': 'Zadanie {key} nie istnieje',
  '{key} is not in this project': 'Zadanie {key} nie należy do tego projektu',
  'The workflow does not allow moving from "{from}" to "{to}"': 'Workflow nie pozwala na przejście z „{from}” do „{to}”',
  'The key {projectKey} is already taken': 'Klucz {projectKey} jest już zajęty',
  '"{name}" is still running; complete it first': 'Sprint „{name}” jeszcze trwa; najpierw go zakończ',

  // ---- custom fields ----
  'There is already a field called "{name}"': 'Istnieje już pole o nazwie „{name}”',
  'There is already a field with the key "{given}"': 'Istnieje już pole o kluczu „{given}”',
  'A key has lower-case letters and digits, with single dashes between them, up to {max} characters':
    'Klucz składa się z małych liter i cyfr rozdzielonych pojedynczymi myślnikami i ma najwyżej {max} znaków',
  'A project has at most {max} fields': 'Projekt może mieć najwyżej tyle pól: {max}',
  'A field has at most {max} options': 'Pole może mieć najwyżej tyle opcji: {max}',
  'The option "{name}" is there twice': 'Opcja „{name}” się powtarza',
  'Issues have the option "{name}", so it can only be archived': 'Opcja „{name}” jest ustawiona w zadaniach, więc można ją tylko zarchiwizować',
  'The project has no field with the key "{field}"': 'Projekt nie ma pola o kluczu „{field}”',
  'The field "{name}" is archived': 'Pole „{name}” jest zarchiwizowane',
  'The option "{option}" of "{name}" is archived': 'Opcja „{option}” pola „{name}” jest zarchiwizowana',
  '"{name}" has no option "{text}"': 'Pole „{name}” nie ma opcji „{text}”',
  '"{name}" takes a text': 'Pole „{name}” przyjmuje tekst',
  '"{name}" takes a number': 'Pole „{name}” przyjmuje liczbę',
  '"{name}" takes a date (YYYY-MM-DD)': 'Pole „{name}” przyjmuje datę (RRRR-MM-DD)',
  '"{name}" takes the name of an option': 'Pole „{name}” przyjmuje nazwę opcji',
  '"{field}" is compared with a number': 'Pole „{field}” porównuje się z liczbą',
  'There is no option called "{text}"': 'Nie ma opcji o nazwie „{text}”',

  // ---- the query language ----
  'Expected an operator after "{field}"': 'Po „{field}” oczekiwano operatora',
  'That operator cannot be used with "{field}"': 'Tego operatora nie można użyć z polem „{field}”',
  'A function cannot be used with "{field}"': 'Z polem „{field}” nie można użyć funkcji',
  'Unknown function {name}()': 'Nieznana funkcja {name}()',
  'Unknown field "{field}"': 'Nieznane pole „{field}”',
  'Cannot order by "{field}"': 'Nie można sortować według „{field}”',
  'There is nobody called "{name}"': 'Nie ma osoby o nazwie „{name}”',
  'There is no sprint called "{name}"': 'Nie ma sprintu o nazwie „{name}”',
  '"{field}" needs a date such as 2026-11-30, -7d or startOfWeek()': 'Pole „{field}” wymaga daty, na przykład 2026-11-30, -7d albo startOfWeek()',
  '"{text}" is not an issue key': '„{text}” nie jest kluczem zadania',
  '"{word}" is not one of: {allowed}': '„{word}” nie jest jedną z dozwolonych wartości: {allowed}',
  '"{field}" takes a word such as failing or passing': 'Pole „{field}” przyjmuje słowo takie jak failing albo passing',
  '"{field}" takes a word such as open or failing': 'Pole „{field}” przyjmuje słowo takie jak open albo failing',
  '"{word}" is not a kind of drift ({kinds})': '„{word}” nie jest rodzajem rozbieżności ({kinds})',

  // ---- AI agents: errors ----
  'Invalid arguments: {error}': 'Nieprawidłowe argumenty: {error}',
  'The query could not be understood at character {position}: {message}': 'Nie udało się zrozumieć zapytania (znak {position}): {t:message}',
  'The model provider rejected the API key ({message})': 'Dostawca modelu odrzucił klucz API ({t:message})',
  'The model provider answered {status}: {message}': 'Dostawca modelu odpowiedział kodem {status}: {t:message}',
  'The model provider kept failing ({failure})': 'Dostawca modelu wciąż zwracał błędy ({t:failure})',
  'The model provider says the account has no credit left ({message})': 'Dostawca modelu informuje, że na koncie nie ma już środków ({t:message})',
  'The model provider says the account has reached a limit of its plan ({message})': 'Dostawca modelu informuje, że konto osiągnęło limit swojego planu ({t:message})',
  '{provider} could not be reached, so the model cannot be checked; try again later': 'Nie udało się połączyć z {provider}, więc nie można sprawdzić modelu; spróbuj ponownie później',
  'The model {model} is not available on {provider}': 'Model {model} nie jest dostępny w {provider}',
  '{provider} has no key in this organization, so no activity can use it; add its key first':
    'Organizacja nie ma klucza dostawcy {provider}, więc żadna czynność nie może go używać; najpierw dodaj jego klucz',
  'status {status}': 'kod {status}',
  'unreachable: {error}': 'brak połączenia: {error}',
  "The proposal's payload is not what its kind takes: {error}": 'Treść propozycji nie pasuje do jej rodzaju: {error}',
  'A breakdown has 1 to {max} items': 'Podział na podzadania ma od 1 do {max} pozycji',
  '{key} is a subtask itself and cannot have subtasks': '{key} samo jest podzadaniem i nie może mieć podzadań',
  'The instructions are longer than {max} characters': 'Wskazówki dla agenta mają więcej niż {max} znaków',
  'There is no tool called "{name}"': 'Nie ma narzędzia o nazwie „{name}”',
  'The run used more than {max} tokens and was stopped': 'Zlecenie zużyło ponad {max} tokenów i zostało zatrzymane',

  // ---- AI agents: what a run reports ----
  'Taken by {name}': 'Podjęte przez: {t:name}',
  'Sent to {name}': 'Wysłane do: {name}',
  'The credential of the runner {name} was revoked, so it takes no more work: start the run again on another runner':
    'Token runnera {name} unieważniono, więc nie bierze on już pracy: uruchom zlecenie ponownie na innym runnerze',
  "Works in {repo}, the project's only repository": 'Pracuje w {repo}, jedynym repozytorium projektu',
  'Asking {model}': 'Pytam model {model}',
  'Asking {model} again (step {step})': 'Pytam model {model} ponownie (krok {step})',
  "{provider} has no key any more, so the organization's default model is used": 'Dostawca {provider} nie ma już klucza, więc używam domyślnego modelu organizacji',
  'Proposed {what}': 'Propozycja: {t:what}',
  'Approved: {what}': 'Zatwierdzono: {t:what}',
  'Rejected: {what}': 'Odrzucono: {t:what}',
  'Approved: {what}; the runner carries it out': 'Zatwierdzono: {t:what}; wykona to runner',
  'Carried out: {what}': 'Wykonano: {t:what}',
  'Could not carry out {what}: {error}': 'Nie udało się wykonać ({t:what}): {t:error}',
  "Done in the runner's app: {what}": 'Wykonano w aplikacji desktopowej: {t:what}',
  "Declined in the runner's app: {what}": 'Odrzucono w aplikacji desktopowej: {t:what}',
  'Could not apply {what}: {why}': 'Nie udało się zastosować ({t:what}): {t:why}',
  'A proposal was refused: {why}': 'Propozycja nie została przyjęta: {t:why}',
  'A search failed: {why}': 'Wyszukiwanie nie powiodło się: {t:why}',
  'The model did not answer within {seconds} seconds': 'Model nie odpowiedział w ciągu {seconds} s',
  'A run of kind {kind} works on a project, not on an issue': 'Run rodzaju {kind} dotyczy projektu, a nie zgłoszenia',
  'A run of kind {kind} works on an issue, not on a project': 'Run rodzaju {kind} dotyczy zgłoszenia, a nie projektu',
  '{key} is not an epic of this project': '{key} nie jest epikiem tego projektu',
  '{key} is not an issue of this project': '{key} nie jest zadaniem tego projektu',
  '{name} is not a type of epic (valid: {valid})': '{name} nie jest typem epiku (poprawne: {valid})',
  '{name} is not a type of issue that goes under an epic (valid: {valid})': '{name} nie jest typem zadania pod epikiem (poprawne: {valid})',
  'Propose 1 to {max} issues (none only with a new epic)': 'Zaproponuj od 1 do {max} zadań (zero tylko z nowym epikiem)',
  'Name at most {max} issues': 'Wymień najwyżej {max} zadań',
  'A report was refused: {why}': 'Raport nie został przyjęty: {t:why}',

  // ---- knowledge base ----
  'The title is longer than {max} characters': 'Tytuł ma więcej niż {max} znaków',
  'The description is longer than {max} characters': 'Opis ma więcej niż {max} znaków',
  'A space needs a name of 1 to {max} characters': 'Przestrzeń musi mieć nazwę o długości od 1 do {max} znaków',
  'The space key {spaceKey} is already taken': 'Klucz przestrzeni {spaceKey} jest już zajęty',
  'The space {space} already exists and is not a {source} import; choose another key': 'Przestrzeń {space} już istnieje i nie pochodzi z importu ({source}); wybierz inny klucz',
  'Someone else saved version {version} of this page; reload it to see their changes': 'Ktoś inny zapisał wersję {version} tej strony; wczytaj ją ponownie, żeby zobaczyć zmiany',
  'Someone else saved version {version} of this page; reload it and choose the tasks again':
    'Ktoś inny zapisał wersję {version} tej strony; wczytaj ją ponownie i jeszcze raz wybierz punkty',
  'The page has no line {number}': 'Strona nie ma wiersza {number}',
  'Line {number} is not an open task': 'Wiersz {number} nie jest otwartym punktem do zrobienia',
  'Line {number} already belongs to {issue}': 'Wiersz {number} należy już do zadania {issue}',

  // ---- Confluence import ----
  'Could not reach Confluence: {error}': 'Nie udało się połączyć z Confluence: {error}',
  '"{id}" is not the id of a Confluence page': '„{id}” nie jest identyfikatorem strony Confluence',
  'Confluence did not take the request: {message}': 'Confluence nie przyjęło żądania: {message}',
  'Confluence sent an answer that is not JSON ({error}); check the address': 'Confluence przysłało odpowiedź, która nie jest JSON-em ({error}); sprawdź adres',
  'Confluence answered with status {status}': 'Confluence odpowiedziało kodem {status}',
  'Confluence kept answering with status {status}; try again later': 'Confluence wciąż odpowiadało kodem {status}; spróbuj ponownie później',
  'The Confluence space {space} has no page with the id {id}': 'W przestrzeni Confluence {space} nie ma strony o identyfikatorze {id}',
  '"{spaceKey}" cannot be a space key here (2 to 10 letters and digits, starting with a letter); choose a target space key':
    '„{spaceKey}” nie może być tutaj kluczem przestrzeni (od 2 do 10 liter i cyfr, zaczyna się od litery); wybierz klucz przestrzeni docelowej',
  'The space {space} already exists and is not a Confluence import; choose another target space key':
    'Przestrzeń {space} już istnieje i nie jest importem z Confluence; wybierz inny klucz przestrzeni docelowej',
  'These edits were not sent to Confluence. {reason}. Until they are, changes made in Confluence do not arrive here; detaching the page keeps the edits here as an ordinary page':
    'Tych zmian nie wysłano do Confluence. {t:reason}. Dopóki nie zostaną wysłane, zmiany wprowadzone w Confluence tu nie docierają; odłączenie strony zachowa te zmiany tutaj jako zwykłą stronę',
  'Connected to {address}': 'Połączono z {address}',
  'The connected Atlassian site {site} has no Confluence; add Confluence to that site, or connect a site that has it':
    'Połączona witryna Atlassiana {site} nie ma Confluence; dodaj Confluence do tej witryny albo połącz witrynę, która je ma',
  'The connected Atlassian site {site} has no Confluence space {space}': 'Połączona witryna Atlassiana {site} nie ma przestrzeni Confluence {space}',
  'Reconnect to Atlassian to grant what Confluence needs now: {scopes}': 'Połącz się ponownie z Atlassianem, aby przyznać to, czego Confluence teraz potrzebuje: {scopes}',
  "The space {space} was imported from {address}, and the organization's Confluence is now {site}, so it cannot be synced both ways; reach {same} again, or switch two-way sync off":
    'Przestrzeń {space} zaimportowano z {address}, a Confluence organizacji to teraz {site}, więc nie można jej synchronizować w obie strony; połącz się ponownie z {same} albo wyłącz synchronizację w obie strony',
  // copied once or kept in sync (TEAM-65)
  'The space {space} already exists; choose another key for the new space': 'Przestrzeń {space} już istnieje; wybierz inny klucz dla nowej przestrzeni',
  'The space {space} is being synced with Confluence; let go of Confluence once that is done':
    'Przestrzeń {space} jest właśnie synchronizowana z Confluence; zerwij powiązanie z Confluence, gdy synchronizacja się skończy',
  'Pages whose edits Confluence did not take: {count} ({title} among them: {reason}). Put them right and sync the space, or detach those pages, before letting go of Confluence':
    'Strony ze zmianami, których Confluence nie przyjęło: {count} (w tym {title}: {t:reason}). Popraw je i zsynchronizuj przestrzeń albo odłącz te strony, zanim zerwiesz powiązanie z Confluence',
  'Pages with edits not sent to Confluence yet: {count} ({title} among them). Sync the space, or detach those pages, before letting go of Confluence':
    'Strony ze zmianami jeszcze niewysłanymi do Confluence: {count} (w tym {title}). Zsynchronizuj przestrzeń albo odłącz te strony, zanim zerwiesz powiązanie z Confluence',
  'Pages whose edits Confluence did not take: {count} ({title} among them: {reason}). Put them right, switch two-way sync on and sync the space, or detach those pages, before letting go of Confluence':
    'Strony ze zmianami, których Confluence nie przyjęło: {count} (w tym {title}: {t:reason}). Popraw je, włącz synchronizację w obie strony i zsynchronizuj przestrzeń albo odłącz te strony, zanim zerwiesz powiązanie z Confluence',
  'Pages with edits not sent to Confluence yet: {count} ({title} among them). Switch two-way sync on and sync the space, or detach those pages, before letting go of Confluence':
    'Strony ze zmianami jeszcze niewysłanymi do Confluence: {count} (w tym {title}). Włącz synchronizację w obie strony i zsynchronizuj przestrzeń albo odłącz te strony, zanim zerwiesz powiązanie z Confluence',
  'Pages made here that wait to be created in Confluence: {count} ({title} among them). Sync the space, moving or renaming those it does not create, or delete those pages here, before letting go of Confluence':
    'Strony utworzone tutaj, które czekają na utworzenie w Confluence: {count} (w tym {title}). Zsynchronizuj przestrzeń, przenosząc lub zmieniając tytuły tych, których synchronizacja nie tworzy, albo usuń te strony tutaj, zanim zerwiesz powiązanie z Confluence',
  'Pages made here that wait to be created in Confluence: {count} ({title} among them). Switch two-way sync on and sync the space, moving or renaming those it does not create, or delete those pages here, before letting go of Confluence':
    'Strony utworzone tutaj, które czekają na utworzenie w Confluence: {count} (w tym {title}). Włącz synchronizację w obie strony i zsynchronizuj przestrzeń, przenosząc lub zmieniając tytuły tych, których synchronizacja nie tworzy, albo usuń te strony tutaj, zanim zerwiesz powiązanie z Confluence',
  'Pages deleted here that wait to be moved to the Confluence trash: {count} ({title} among them). Sync the space, or switch two-way sync off to keep them deleted here only, before letting go of Confluence':
    'Strony usunięte tutaj, które czekają na przeniesienie do kosza Confluence: {count} (w tym {title}). Zsynchronizuj przestrzeń albo wyłącz synchronizację w obie strony, aby zostały usunięte tylko tutaj, zanim zerwiesz powiązanie z Confluence',
  'Someone is letting go of Confluence for the space {space}; try again once that is done':
    'Ktoś właśnie zrywa powiązanie przestrzeni {space} z Confluence; spróbuj ponownie, gdy to się skończy',
  // resolving conflicts while a space is synced (TEAM-58)
  'The space {space} is being synced with Confluence; resolve the conflict once that is done':
    'Przestrzeń {space} jest właśnie synchronizowana z Confluence; rozwiąż konflikt, gdy synchronizacja się skończy',
  'Someone is resolving a conflict of a page in the space {space} with Confluence; try again once that is done':
    'Ktoś właśnie rozwiązuje konflikt strony z Confluence w przestrzeni {space}; spróbuj ponownie, gdy to się skończy',
  'No GitHub App installation of this organization reaches {repo}': 'Żadna instalacja aplikacji GitHub tej organizacji nie sięga do {repo}',
  'You signed in through your organization, and no GitHub App installation of it reaches {repo}, so comments and reviews there are not sent as you; sign in with a password to send them':
    'Zalogowano Cię przez Twoją organizację, a żadna instalacja aplikacji GitHub tej organizacji nie sięga do {repo}, więc komentarze i recenzje nie są tam wysyłane w Twoim imieniu; żeby je wysłać, zaloguj się hasłem',
  'This organization lets you in only with a company account, and no GitHub App installation of it reaches {repo}, so comments and reviews there are not sent as you; write them on GitHub, or ask an owner to install the app there':
    'Do tej organizacji wejdziesz tylko kontem firmowym, a żadna jej instalacja aplikacji GitHub nie sięga do {repo}, więc komentarze i recenzje nie są tam wysyłane w Twoim imieniu; napisz je na GitHubie albo poproś właściciela o zainstalowanie tam aplikacji',

  // ---- Jira: sending changes ----
  "Jira's answer could not be read ({error})": 'Nie udało się odczytać odpowiedzi Jiry ({error})',
  'Jira refused the change: {message}': 'Jira odrzuciła zmianę: {message}',
  'Jira did not register the webhooks: {reasons}': 'Jira nie zarejestrowała webhooków: {reasons}',
  'Jira registered only {made} of {wanted} webhooks': 'Jira zarejestrowała tylko {made} z {wanted} webhooków',
  'Jira does not say whether a board has {name}': 'Jira nie mówi, czy tablica ma włączoną funkcję {name}',
  'Jira refused the change with status {status}': 'Jira odrzuciła zmianę kodem {status}',
  'Jira has no issue type that stands for “{name}”; choose one Jira has': 'Jira nie ma typu zadania odpowiadającego „{name}”; wybierz taki, który ma',
  '{key} exists only here, and Jira would give its key to another issue; delete it, or create issues in Jira until their keys are past it': '{key} istnieje tylko tutaj, a Jira nadałaby ten klucz innemu zadaniu; usuń je albo twórz zadania w Jirze, aż ich klucze go miną',
  "Jira created {key}, but an issue here that is not Jira's has that key; delete it and import from Jira again": 'Jira utworzyła {key}, ale ten klucz ma już tutaj zadanie spoza Jiry; usuń je i ponownie zaimportuj z Jiry',
  'Jira created the issue as {key}, which is no key of this project': 'Jira utworzyła zadanie jako {key}, a to nie jest klucz tego projektu',
  "Jira's workflow has no step from where the issue is to “{wanted}”": 'Workflow w Jirze nie ma przejścia z obecnego statusu zadania do „{wanted}”',
  '{message} (already created in Jira, and here with the next import: {keys})': '{t:message} (w Jirze powstały już, a tu pojawią się z następnym importem: {keys})',
  'The link to {key} is of the type “{type}”, which only Jira has; remove it in Jira': 'Powiązanie z {key} jest typu „{type}”, który ma tylko Jira; usuń je w Jirze',
  '“{name}” differs from Jira\'s ({here} here, {there} in Jira); make them the same on either side':
    '„{name}” różni się od tego w Jirze (tutaj {here}, w Jirze {there}); wyrównaj po jednej ze stron',
  'Jira renamed “{name}” to “{new}”, a name another one here has; give one of them another name':
    'Jira zmieniła nazwę „{name}” na „{new}”, a taką nazwę ma tu już co innego; zmień jedną z nich',
  'Sprint “{name}” is completed in Jira once the issues moved out of it here are moved there':
    'Sprint „{name}” zostanie zakończony w Jirze, gdy zadania, które go tu opuściły, zostaną tam przeniesione',
  '“{name}” was changed here and in Jira ({here} here, {there} in Jira); make them the same on either side': '„{name}” zmieniono tutaj i w Jirze (tutaj: {here}, w Jirze: {there}); zrób je takie same po jednej ze stron',
  'Sprint “{name}” was changed here and in Jira; make them the same on either side': 'Sprint „{name}” zmieniono tutaj i w Jirze; zrób je takie same po jednej ze stron',
  "Sprint “{name}” differs from Jira's; make them the same on either side": 'Sprint „{name}” różni się od tego w Jirze; zrób je takie same po jednej ze stron',
  "Jira's project has no scrum board that “{name}” could be made on": 'Projekt w Jirze nie ma tablicy scrumowej, na której mógłby powstać „{name}”',
  'Jira has no issue type that stands for “{name}”': 'Jira nie ma typu zadania odpowiadającego „{name}”',
  '{name} has no account in Jira that is known here': 'Nie znamy konta tej osoby w Jirze: {t:name}',
  'The sprint “{name}” is not in Jira': 'Sprintu „{name}” nie ma w Jirze',
  'The version “{name}” is not in Jira': 'Wersji „{name}” nie ma w Jirze',
  'The component “{name}” is not in Jira': 'Komponentu „{name}” nie ma w Jirze',
  'The file “{filename}” could not be read': 'Nie udało się odczytać pliku „{filename}”',
  'Somebody changed it in Jira at the same moment; the value from here was written over theirs ({fields})': 'Ktoś zmienił to w Jirze w tej samej chwili; wartość stąd nadpisała tamtą ({fields})',

  // ---- Jira import: errors ----
  'Could not reach Resend: {error}': 'Nie udało się połączyć z Resend: {error}',
  'Resend did not send the message: HTTP {status}': 'Resend nie wysłał wiadomości: HTTP {status}',
  'Resend did not send the message: {said}': 'Resend nie wysłał wiadomości: {said}',
  'Could not connect to the mail server: {why}': 'Nie udało się połączyć z serwerem poczty: {t:why}',
  'The connection to the mail server could not be encrypted: {error}': 'Nie udało się zaszyfrować połączenia z serwerem poczty: {error}',
  'The connection to the mail server broke: {error}': 'Połączenie z serwerem poczty zostało przerwane: {error}',
  'The mail server refused the connection: {said}': 'Serwer poczty odrzucił połączenie: {said}',
  'The mail server did not switch encryption on: {said}': 'Serwer poczty nie włączył szyfrowania: {said}',
  'The mail server refused the sign-in: {said}': 'Serwer poczty odrzucił logowanie: {said}',
  'The mail server did not take the sender: {said}': 'Serwer poczty nie przyjął nadawcy: {said}',
  'The mail server did not take the message: {said}': 'Serwer poczty nie przyjął wiadomości: {said}',
  // Why mail stands still (Settings → E-mail), when the key was stored under another TEAM_HUB_SECRET_KEY.
  'the stored secret "{name}" cannot be read with this instance key': 'zapisanego sekretu „{name}” nie da się odczytać kluczem tej instancji',
  'Could not reach Jira: {error}': 'Nie udało się połączyć z Jirą: {error}',
  'The file broke off while it came from Jira: {error}': 'Pobieranie pliku z Jiry zostało przerwane: {error}',
  'Jira sent the file on to another address: {address}': 'Jira przekierowała pobieranie pliku pod inny adres: {address}',
  'Jira sent an answer that is not JSON ({error}); check the address': 'Jira przysłała odpowiedź, która nie jest JSON-em ({error}); sprawdź adres',
  'Jira answered: {message}': 'Jira odpowiedziała: {t:message}',
  'Jira answered with status {status}': 'Jira odpowiedziała kodem {status}',
  'Could not reach GitLab: {error}': 'Nie udało się połączyć z GitLabem: {error}',
  'GitLab answered with status {status}': 'GitLab odpowiedział kodem {status}',
  'GitLab cannot reach {url}: the administrator of this instance sets TEAM_HUB_BASE_URL to its public https address':
    'GitLab nie może połączyć się z {url}: administrator tej instancji ustawia w TEAM_HUB_BASE_URL jej publiczny adres https',
  'Not everything could be read; team-hub asks for the rest again: {error}':
    'Nie wszystko udało się odczytać; o resztę team-hub zapyta ponownie: {t:error}',
  'Jira kept answering with status {status}; try again later': 'Jira wciąż odpowiadała kodem {status}; spróbuj ponownie później',
  '"{projectKey}" cannot be a project key here (2 to 10 letters and digits, starting with a letter), and issue keys must stay as they are':
    '„{projectKey}” nie może być tutaj kluczem projektu (od 2 do 10 liter i cyfr, zaczyna się od litery), a klucze zadań muszą pozostać bez zmian',
  "A project with the key {projectKey} already exists here. Choose “import into the existing project” to add Jira's issues to it.":
    'Projekt o kluczu {projectKey} już tu istnieje. Wybierz „Importuj do istniejącego projektu”, żeby dodać do niego zadania z Jiry.',
  'An import of {projectKey} is still running; wait for it or cancel it': 'Import projektu {projectKey} jeszcze trwa; poczekaj na jego koniec albo go anuluj',
  'The file has no issues of {projectKey}': 'W pliku nie ma zadań projektu {projectKey}',
  'Connected to {title} at {address}': 'Połączono: {title} ({address})',
  'The connected Atlassian site {site} has no Jira; add Jira to that site, or connect a site that has it':
    'Połączona witryna Atlassiana {site} nie ma Jiry; dodaj Jirę do tej witryny albo połącz witrynę, która ją ma',
  'Reconnect to Atlassian to grant what Jira needs now: {scopes}': 'Połącz się ponownie z Atlassianem, aby przyznać to, czego Jira teraz potrzebuje: {scopes}',
  "This project came from {address}, and the organization's Jira is now {site}; its changes are not sent to another site. Connect the organization to {same} again, or switch sending off":
    'Ten projekt pochodzi z {address}, a Jira organizacji to teraz {site}; jego zmiany nie są wysyłane do innej witryny. Połącz organizację ponownie z {same} albo wyłącz wysyłanie',
  "This project came from {address}, and the organization's Jira is now {site}; it is not read from another site":
    'Ten projekt pochodzi z {address}, a Jira organizacji to teraz {site}; nie jest odczytywany z innej witryny',

  // ---- Jira import: the report ----
  'Row {line} has no issue key': 'Wiersz {line} nie ma klucza zadania',
  'Row {line}: "{text}" is not an issue key': 'Wiersz {line}: „{text}” nie jest kluczem zadania',
  '{project}-{number} appears more than once; the first row counts': '{project}-{number} występuje więcej niż raz; liczy się pierwszy wiersz',
  '{key}: the creation date "{value}" was not understood; the time of the import is used': '{key}: nie udało się odczytać daty utworzenia „{value}”; użyto czasu importu',
  '{key}: its parent is not in the file': '{key}: zadania nadrzędnego nie ma w pliku',
  '{key}: {parent} cannot be its parent here (epics hold stories, tasks and bugs; those hold subtasks)':
    '{key}: {parent} nie może być tutaj zadaniem nadrzędnym (epiki zawierają historyjki, zadania i błędy, a te zawierają podzadania)',
  '{key}: its parent {parent} is in another project': '{key}: zadanie nadrzędne {parent} jest w innym projekcie',
  '{key}: its parent {parent} was not imported': '{key}: zadanie nadrzędne {parent} nie zostało zaimportowane',
  '{key}: it has {count} fix versions; the first, “{name}”, is kept': '{key}: ma kilka wersji ({count}); zostaje pierwsza, „{name}”',
  '{key}: {points} story points is outside what an estimate can be here': '{key}: {points} pkt to wartość spoza zakresu, jaki może mieć tutaj szacunek',
  'only the first {count} comments came through: {error}': 'udało się pobrać tylko początkowe komentarze ({count}): {t:error}',
  'only the first {count} work logs came through: {error}': 'udało się pobrać tylko początkowe wpisy czasu pracy ({count}): {t:error}',
  'its history is incomplete: {error}': 'historia jest niepełna: {t:error}',
  '{key}: “{name}” stays in Jira: it is larger than 25 MB': '{key}: „{name}” zostaje w Jirze: ma więcej niż 25 MB',
  "{key}: “{name}” stays in Jira: the organization's storage quota is used up": '{key}: „{name}” zostaje w Jirze: limit miejsca organizacji jest wyczerpany',
  '{key}: “{name}” stays in Jira: the server is short of disk space': '{key}: „{name}” zostaje w Jirze: na serwerze brakuje miejsca na dysku',
  '{key}: “{name}” stays in Jira: it could not be brought here ({error})': '{key}: „{name}” zostaje w Jirze: nie udało się go tu przenieść ({t:error})',
  '{key}: “{name}” comes from Jira with a later read: it could not be brought now ({error})':
    '{key}: „{name}” przyjdzie z Jiry przy późniejszym odczycie: teraz nie udało się go przenieść ({t:error})',
  'The issue type “{jiraName}” was not in the mapping; it was added as “{name}”': 'Typu zadania „{jiraName}” nie było w mapowaniu; został dodany jako „{name}”',
  'The type “{name}” already exists here on the {level} level; that level is kept': 'Typ „{name}” już tu istnieje na poziomie „{level}”; ten poziom zostaje',
  "The status “{jiraName}” is not in the project's workflow any more; it was kept for the history, off the board":
    'Statusu „{jiraName}” nie ma już w workflow projektu; został zachowany na potrzeby historii, poza tablicą',
  'Sprint {id}': 'Sprint {id}',
  'Jira runs “{running}” and “{name}” at the same time; a project here runs one sprint at a time, so “{planned}” is planned, not running':
    'W Jirze sprinty „{running}” i „{name}” trwają jednocześnie; tutaj w projekcie trwa jeden sprint naraz, więc „{planned}” jest zaplanowany, a nie trwający',
  '“{running}” runs here but not in Jira; a project here runs one sprint at a time, so “{planned}” is planned, not running':
    'Sprint „{running}” trwa tutaj, ale nie w Jirze; tutaj w projekcie trwa jeden sprint naraz, więc „{planned}” jest zaplanowany, a nie trwający',
  'Sprint “{name}” ran here before the import and is planned now, as Jira has it':
    'Sprint „{name}” trwał tutaj przed importem, a teraz jest zaplanowany, tak jak w Jirze',
  'Sprint “{name}” differs from Jira and may have been planned here; it was left as it is here':
    'Sprint „{name}” różni się od tego w Jirze i mógł zostać zaplanowany tutaj; został zostawiony taki, jaki jest tutaj',
  'Sprint “{name}” was changed here and in Jira; it was left as it is here':
    'Sprint „{name}” zmieniono tutaj i w Jirze; został zostawiony taki, jaki jest tutaj',
  'Links of the type “{type}” were imported as “relates to”': 'Powiązania typu „{type}” zaimportowano jako „dotyczy”',
  '{count} links point to issues that are not here (other projects, or issues that were not imported)':
    'Powiązania prowadzące do zadań, których tu nie ma (inne projekty albo zadania, których nie zaimportowano): {count}',
  '{key}: 1 comment was edited here and in Jira; the text here was kept':
    '{key}: 1 komentarz edytowano tutaj i w Jirze; tekst został zostawiony taki, jaki jest tutaj',
  '{key}: {kept} comments were edited here and in Jira; the texts here were kept':
    '{key}: komentarze edytowane tutaj i w Jirze ({kept}); ich teksty zostały zostawione takie, jakie są tutaj',
  '{key}: Jira no longer has it under this key; it is not read again':
    '{key}: Jira nie ma już tego zadania pod tym kluczem; nie będzie ono wczytywane ponownie',
  '{key}: Jira says it no longer has it under this key ({times} of {most}); after the third such answer it is not read again':
    '{key}: Jira odpowiada, że nie ma już tego zadania pod tym kluczem ({times} z {most}); po trzeciej takiej odpowiedzi nie będzie ono wczytywane ponownie',
  'Jira did not answer while the issues that did not come through whole were read again: {problem}. The others wait for the next import ({left} of them)':
    'Jira nie odpowiedziała podczas ponownego wczytywania zadań, które nie przeszły w całości: {problem}. Pozostałe czekają na następny import ({left})',
  'An import reads at most {most} issues again that did not come through whole; {behind} more of them wait for the next one':
    'Import wczytuje ponownie najwyżej {most} zadań, które nie przeszły w całości; więcej z nich czeka do następnego importu ({behind})',

  // ---- GitHub ----
  'GitHub is unreachable: {error}': 'Nie udało się połączyć z GitHubem: {error}',
  'GitHub answered {status} to {method} {path}: {message}': 'GitHub odpowiedział kodem {status} na {method} {path}: {t:message}',
  '{owner}/{name} is already connected to project {project}': 'Repozytorium {owner}/{name} jest już podłączone do projektu {project}',
  '{owner}/{name} is already connected to another project': 'Repozytorium {owner}/{name} jest już podłączone do innego projektu',
  'A branch name pattern has to contain {key}: code is linked to issues by the key in its branch': 'Wzorzec nazwy gałęzi musi zawierać {key}: kod łączy się z zadaniem po kluczu w nazwie gałęzi',
  'A branch name pattern has to keep {key} apart from letters and digits, for example with - or /, so the key can be read back': 'We wzorcu nazwy gałęzi {key} musi być oddzielony od liter i cyfr, na przykład znakiem - albo /, żeby dało się odczytać klucz',
  'A branch name pattern may use {type}, {key}, {summary}, letters, digits and - _ . /, and must not start or end with / or .': 'Wzorzec nazwy gałęzi może zawierać {type}, {key}, {summary}, litery, cyfry oraz - _ . /, i nie może zaczynać się ani kończyć znakiem / albo .',
  "GitHub cannot reach {url}: set TEAM_HUB_BASE_URL to this instance's public https address first":
    'GitHub nie dotrze do adresu {url}: najpierw ustaw TEAM_HUB_BASE_URL na publiczny adres https tej instancji',
  "GitHub did not send the app's {name}": 'GitHub nie przesłał pola aplikacji: {name}',
  'GitHub did not accept the authorization: {reason}': 'GitHub nie przyjął autoryzacji: {t:reason}',
  'GitHub did not renew the token: {reason}': 'GitHub nie odnowił tokenu: {t:reason}',
  'GitHub answered {status}': 'GitHub odpowiedział kodem {status}',

  // ---- what a shared runner signs in with ----
  "Give the runner's credential a name of at most {max} characters": 'Nadaj tokenowi runnera nazwę o długości najwyżej {max} znaków',

  // ---- GitHub: the log of webhook deliveries ----
  'ignored: {reason}': 'pominięto: {t:reason}',
  'branch {branch} created': 'utworzono gałąź {branch}',
  'branch {branch} deleted': 'usunięto gałąź {branch}',
  'branch {branch}: {count} new commits linked': 'gałąź {branch}: powiązano nowe commity ({count})',
  'pull request #{number} {action}': 'pull request #{number}: {action}',
  'checks {state}': 'testy {t:state}',
  'failed: {error}': 'nie udało się: {t:error}',
  '{key} moved ({trigger})': '{key}: zmieniono status ({trigger})',
  '{key} moved by commit': '{key}: status zmieniony przez commit',
  '{key} commented': '{key}: dodano komentarz',
  '{key} logged {minutes}m': '{key}: zapisano czas pracy ({minutes} min)',
  '{key}: no status called "{name}"': '{key}: nie ma statusu o nazwie „{name}”',

  // ---- tests (e2e) ----
  'The report is not valid JSON: {error}': 'Raport nie jest poprawnym JSON-em: {error}',
  'Unknown report schema "{version}"; expected report-1': 'Nieznany schemat raportu „{version}”; oczekiwano report-1',
  'The JUnit file is not valid XML: {error}': 'Plik JUnit nie jest poprawnym XML-em: {error}',
  '"meta" is not understood: {error}': 'Nie udało się odczytać pola "meta": {error}',
  'This job has ended ({state})': 'To uruchomienie już się zakończyło ({state})',
  'The upload broke off: {error}': 'Przesyłanie zostało przerwane: {error}',
  '{what} must be one line of plain text': 'Nieprawidłowa wartość ({t:what}): wymagany jeden wiersz zwykłego tekstu',
  '{what} can be at most {max} characters': 'Zbyt długa wartość ({t:what}): najwyżej {max} znaków',
  '"{name}" cannot name a variable: use letters, digits and _, not starting with a digit':
    '„{name}” nie może być nazwą zmiennej: użyj liter, cyfr i znaku _, nie zaczynając od cyfry',
  'The value of {name} can be at most {max} characters': 'Wartość {name} może mieć najwyżej {max} znaków',
  'The timeout is between 1 and {max} minutes': 'Limit czasu to od 1 do {max} minut',
  'A batch of tests to verify holds between 1 and {max} tests': 'Partia testów do weryfikacji ma od 1 do {max} testów',
  'The goal of an exploration can be at most {max} characters': 'Cel eksploracji może mieć najwyżej {max} znaków',
  'At most {max} findings can be filed at once': 'Naraz można zgłosić najwyżej {max} znalezisk',
  // The step library of a project (TEAM-84).
  'The title of a step can be at most {max} characters': 'Tytuł kroku może mieć najwyżej {max} znaków',
  'The instruction of a step can be at most {max} characters': 'Polecenie kroku może mieć najwyżej {max} znaków',
  'The library of a project holds at most {max} steps': 'Biblioteka projektu mieści najwyżej {max} kroków',
  'At most {max} steps can be looked for at once': 'Naraz można wyszukać najwyżej {max} kroków',
  'At most {max} steps can be saved at once': 'Naraz można zapisać najwyżej {max} kroków',
  'Step {index} is chosen twice': 'Krok {index} wybrano dwa razy',
  'At most {max} tests can be made at once': 'Naraz można utworzyć najwyżej {max} testów',
  'The exploration has no step {index}': 'Eksploracja nie ma kroku {index}',
  'Step {index} of the exploration did not pass, so it cannot become a regression test': 'Krok {index} eksploracji się nie udał, więc nie może stać się testem regresji',
  'Step {index} of the exploration has no instruction to replay': 'Krok {index} eksploracji nie ma polecenia do odtworzenia',
  'The exploration has no finding {finding}': 'Eksploracja nie ma znaleziska {finding}',
  // Scenarios composed of the library's steps (TEAM-84).
  'This step is used in scenarios of the library ({count}): take it out of each of them before deleting it':
    'Ten krok jest używany w scenariuszach biblioteki ({count}): usuń go z każdego z nich, zanim go skasujesz',
  'The name of a scenario can be at most {max} characters': 'Nazwa scenariusza może mieć najwyżej {max} znaków',
  'The description of a scenario can be at most {max} characters': 'Opis scenariusza może mieć najwyżej {max} znaków',
  // TEAM-93: a secret's value or an account's password in a scenario's name or description; a stale change of a library step.
  'The name of a scenario cannot hold the value of the secret {secret}: write the name without it': 'Nazwa scenariusza nie może zawierać wartości sekretu {secret}: napisz nazwę bez niej',
  'The name of a scenario cannot hold the password of the test account {account}: write the name without it':
    'Nazwa scenariusza nie może zawierać hasła konta testowego {account}: napisz nazwę bez niego',
  'The description of a scenario cannot hold the value of the secret {secret}: write the description without it': 'Opis scenariusza nie może zawierać wartości sekretu {secret}: napisz opis bez niej',
  'The description of a scenario cannot hold the password of the test account {account}: write the description without it':
    'Opis scenariusza nie może zawierać hasła konta testowego {account}: napisz opis bez niego',
  'This step was changed meanwhile and is at version {version} now: read it again and make the change over that version':
    'Ktoś w międzyczasie zmienił ten krok i ma on teraz wersję {version}: wczytaj go ponownie i wprowadź zmianę na tej wersji',
  'Step {index} is merged into "{title}", which was changed meanwhile and is at version {version} now: open the dialog again and merge into that version':
    'Krok {index} jest scalany z krokiem „{title}”, który ktoś w międzyczasie zmienił i który ma teraz wersję {version}: otwórz okno ponownie i scal go z tą wersją',
  'A scenario has at most {max} steps': 'Scenariusz ma najwyżej {max} kroków',
  'The library of a project holds at most {max} scenarios': 'Biblioteka projektu mieści najwyżej {max} scenariuszy',
  'Step {position} is not in the library of this project': 'Kroku {position} nie ma w bibliotece tego projektu',
  'Step {position} signs in: pick the test account it signs in as': 'Krok {position} to logowanie: wybierz konto testowe, na które się loguje',
  'Step {position} takes no test account: only the login step signs in as one': 'Krok {position} nie przyjmuje konta testowego: na konto loguje tylko krok logowania',
  'Step {position} uploads a file: pick the test file it uploads': 'Krok {position} wczytuje plik: wybierz plik testowy, który wczytuje',
  "Step {position} uploads a file that is not one of the project's test files": 'Krok {position} wczytuje plik, którego nie ma wśród plików testowych projektu',
  'Step {position} takes no test file: only the upload step uploads one': 'Krok {position} nie przyjmuje pliku testowego: plik wczytuje tylko krok wczytania pliku',
  'The name of a test file can be at most {max} characters': 'Nazwa pliku testowego może mieć najwyżej {max} znaków',
  'The project has a test file named {name} already: delete it first, or upload this one under another name':
    'Projekt ma już plik testowy o nazwie {name}: najpierw go usuń albo wgraj ten pod inną nazwą',
  'This test file is uploaded by steps of scenarios ({count}): take it out of each of them before deleting it':
    'Ten plik testowy wczytują kroki scenariuszy ({count}): usuń go z każdego z nich, zanim go skasujesz',
  // Runs of scenarios composed in team-hub (TEAM-84).
  'Step {number} has no instruction for the model': 'Krok {number} nie ma polecenia dla modelu',
  'Step {number} uses the secret {name}, which the project does not have: a project administrator adds it in Project settings → Tests':
    'Krok {number} używa sekretu {name}, którego projekt nie ma: administrator projektu dodaje go w Ustawienia projektu → Testy',
  'The secret {name} is shorter than {min} characters, so it cannot be hidden from the model and the reports: make it longer in Project settings → Tests':
    'Sekret {name} ma mniej niż {min} znaków, więc nie da się go ukryć przed modelem i w raportach: wydłuż go w Ustawienia projektu → Testy',
  "The secret {name} has the name a runner gives the organization's model key ({key}): rename it in Project settings → Tests":
    'Sekret {name} ma nazwę, którą runner nadaje kluczowi modelu organizacji ({key}): zmień ją w Ustawienia projektu → Testy',
  'The secrets {first} and {second} are one secret to e2e: rename one of them': 'Sekrety {first} i {second} to dla e2e jeden sekret: zmień nazwę jednego z nich',
  'Step {number} signs in: its text cannot name a secret called username or password':
    'Krok {number} to logowanie: jego tekst nie może wskazywać sekretu o nazwie username ani password',
  'Step {number} signs in, but names no test account': 'Krok {number} to logowanie, ale nie wskazuje konta testowego',
  'Step {number} uploads a file, but names no test file': 'Krok {number} wczytuje plik, ale nie wskazuje pliku testowego',
  'A scenario can upload at most {max} different test files: split it into shorter scenarios':
    'Scenariusz może wczytać najwyżej {max} różnych plików testowych: podziel go na krótsze scenariusze',
  "The test file {name} is not among the project's test files: upload it in Project settings → Tests, or pick another":
    'Pliku testowego {name} nie ma wśród plików testowych projektu: wgraj go w Ustawienia projektu → Testy albo wybierz inny',
  // What the runner says when a scenario's test file does not come (apps/desktop/core, TEAM-89).
  'The test file {name} could not be downloaded: {error}': 'Plik testowy {name} nie został pobrany: {t:error}',
  "The test file {name} that came is not the one team-hub keeps: its size or its SHA-256 differs.":
    'Plik testowy {name}, który przyszedł, nie jest tym, który przechowuje team-hub: różni się rozmiarem albo sumą SHA-256.',
  "\"{name}\" is not a name a test file can have in team-hub's own suite.": '„{name}” nie może być nazwą pliku testowego we własnym zestawie team-hub.',
  'The test file {name} could not be written: {error}': 'Nie udało się zapisać pliku testowego {name}: {error}',
  'The test file {name} takes more than 25 MB, more than a test file may.': 'Plik testowy {name} zajmuje więcej niż 25 MB, a tyle plik testowy mieć nie może.',
  'The scenario came with {count} test files, more than the {most} a run takes.': 'Scenariusz przyszedł z plikami testowymi w liczbie {count}, a uruchomienie przyjmuje najwyżej {most}.',
  'The folder of the test files could not be made: {error}': 'Nie udało się utworzyć folderu plików testowych: {error}',
  // The expected result of a scenario (TEAM-89).
  'The step that downloads the result is step {position}, but the scenario has {count} steps: pick one of them, or leave it to the last step':
    'Krok, który pobiera wynik, to krok {position}, a scenariusz ma kroków: {count}; wybierz jeden z nich albo zostaw to ostatniemu krokowi',
  'The step that downloads the result is step {position}, but the scenario has {count} steps: pick another in the scenario':
    'Krok, który pobiera wynik, to krok {position}, a scenariusz ma kroków: {count}; wybierz w scenariuszu inny',
  'This test file is the expected result of scenarios ({count}): take it out of each of them before deleting it':
    'Ten plik testowy jest plikiem oczekiwanym scenariuszy ({count}): usuń go z każdego z nich, zanim go skasujesz',
  'The downloaded file is larger than {size} MB, too large to compare': 'Pobrany plik ma ponad {size} MB, jest za duży, by go porównać',
  // The limits of the child process the files are compared in (TEAM-92, compare_process.rs).
  'The files could not be compared: comparing them took longer than {seconds} seconds':
    'Nie udało się porównać plików: porównanie trwało dłużej niż {seconds} s',
  'The files could not be compared: reading them needed more than {size} MB of memory':
    'Nie udało się porównać plików: ich odczyt wymagał ponad {size} MB pamięci',
  'file type: {actual} instead of {expected}': 'typ pliku: {t:actual} zamiast {t:expected}',
  'the content differs ({actual} bytes instead of {expected})': 'zawartość się różni (bajtów: {actual} zamiast {expected})',
  'pages: {actual} instead of {expected}': 'liczba stron: {actual} zamiast {expected}',
  'page {n}: the text differs (expected “{was}”, got “{is}”)': 'strona {n}: tekst się różni (oczekiwano „{was}”, jest „{is}”)',
  'size {aw}x{ah} instead of {ew}x{eh}': 'rozmiar {aw}x{ah} zamiast {ew}x{eh}',
  'page {n}: the images or forms it draws differ': 'strona {n}: rysowane na niej obrazy lub formularze się różnią',
  '{count} pixels differ ({percent}%)': 'różniące się piksele: {count} ({percent}%)',
  'missing from the ZIP: {name}': 'brak w pliku ZIP: {name}',
  'not expected in the ZIP: {name}': 'nieoczekiwany w pliku ZIP: {name}',
  'file {name}: {difference}': 'plik {name}: {t:difference}',
  '…and {more} more': '…i jeszcze {more}',
  'the PDF cannot be read: {error}': 'nie da się odczytać PDF-a: {error}',
  'the PDF has more than {max} pages': 'PDF ma ponad {max} stron',
  'page {n} of the PDF cannot be read: {error}': 'nie da się odczytać strony {n} PDF-a: {error}',
  'the image cannot be read: {error}': 'nie da się odczytać obrazu: {error}',
  'the image has more than {max} megapixels': 'obraz ma ponad {max} megapikseli',
  'the ZIP cannot be read: {error}': 'nie da się odczytać pliku ZIP: {error}',
  'the ZIP holds more than {max} files': 'plik ZIP zawiera ponad {max} plików',
  "Step {number} signs in as {account}, which is not one of the project's test accounts": 'Krok {number} loguje się na konto {account}, którego nie ma wśród kont testowych projektu',
  'The test account {account} has no login: a project administrator types it in Project settings → Tests':
    'Konto testowe {account} nie ma loginu: administrator projektu wpisuje go w Ustawienia projektu → Testy',
  'The test account {account} has no password: a project administrator types it in Project settings → Tests':
    'Konto testowe {account} nie ma hasła: administrator projektu wpisuje je w Ustawienia projektu → Testy',
  'The secret {name} holds the login of the test account {account}, which the scenario signs in as: e2e would hide that login in the sign-in, so leave the secret out of the steps':
    'Sekret {name} zawiera login konta testowego {account}, na które loguje się scenariusz: e2e ukryłby ten login przy logowaniu, więc nie używaj tego sekretu w krokach',
  "The scenario's run left no report at {report} ({command} ended with {how}): {line}":
    'Uruchomienie scenariusza nie zostawiło raportu w {report} ({command} zakończyło się: {t:how}): {line}',
  "The scenario's run left no report at {report} ({command} ended with {how}). Its output is in the log.":
    'Uruchomienie scenariusza nie zostawiło raportu w {report} ({command} zakończyło się: {t:how}). Jego wynik jest w logu.',
  "team-hub's own suite came without the scenario's test, {file}. Update team-hub.": 'Własny zestaw team-hub przyszedł bez testu scenariusza, {file}. Zaktualizuj team-hub.',
  "The config of the scenario's run could not be written: {error}": 'Nie udało się zapisać konfiguracji uruchomienia scenariusza: {error}',
  'The test of the scenario would take more than {size} KB: split it into shorter scenarios': 'Test scenariusza zająłby więcej niż {size} KB: podziel go na krótsze scenariusze',
  'Finding {finding} of the exploration says neither what was expected nor what happened':
    'Znalezisko {finding} eksploracji nie mówi ani, czego oczekiwano, ani, co się stało',
  'The tests would take more than {size} KB: pick fewer steps and findings': 'Testy zajęłyby więcej niż {size} KB: wybierz mniej kroków i znalezisk',
  'The folder of the tests can be at most {max} characters': 'Folder testów może mieć najwyżej {max} znaków',
  'The run did not include it: {error}': 'Przebieg go nie objął: {error}',
  'It did not pass: {why}': 'Nie przeszedł: {why}',
  'The run lost its signed-in session, a problem of the run and not of the test: verify it again. {why}':
    'Przebieg stracił sesję zalogowanego użytkownika, to problem przebiegu, a nie testu: zweryfikuj go ponownie. {why}',
  'It failed, but not by an assertion, so not on the finding: {why}': 'Nie przeszedł, ale nie na asercji, więc nie na znalezisku: {why}',
  'No GitHub App connection reaches {repo} in this project, so the verified tests could not be proposed as a pull request':
    'Żadne połączenie aplikacji GitHub nie sięga {repo} w tym projekcie, więc sprawdzonych testów nie dało się zaproponować jako pull requesta',
  'The branches {names} exist already in {repo}': 'Gałęzie {names} już istnieją w {repo}',
  // What the runner says when it cannot verify the tests (apps/desktop/core).
  "The suite's test files do not include {files}: pick a folder its config finds tests in.":
    'Pliki testów zestawu nie obejmują {files}: wybierz folder, w którym jego konfiguracja znajduje testy.',
  'e2e list ended with {how}, so the tests could not be found in the suite.': 'e2e list zakończyło się ({t:how}), więc nie udało się znaleźć testów w zestawie.',
  'The config of the verification could not be written: {error}': 'Nie udało się zapisać konfiguracji weryfikacji: {error}',
  'The server did not take the report: {error}': 'Serwer nie przyjął raportu: {error}',
  // TEAM-63: why a job of the runner failed (apps/desktop/core).
  'The checkout failed: {error}': 'Pobranie kodu (checkout) nie powiodło się: {error}',
  "Stopped after {minutes} minutes, the project's limit for a job.": 'Zatrzymano po {minutes} min: tyle wynosi limit projektu na jedno zadanie.',
  // TEAM-133: an exploration's steps and time limit, as the runner says why its job failed.
  "Stopped after {total} minutes, the exploration's time limit of {minutes} minutes plus {margin} for cloning, installing and uploading.":
    'Zatrzymano po {total} min: to limit czasu eksploracji ({minutes} min) i {margin} min na pobranie kodu, instalację i wysłanie wyników.',
  '{steps} is not a number of steps an exploration can take: 1 to 100.': '{steps} to nie jest liczba kroków, jaką może mieć eksploracja: od 1 do 100.',
  '{ms} ms is not a time limit an exploration can have: 180000 to 7200000 ms (3 minutes to 2 hours).':
    '{ms} ms to nie jest limit czasu, jaki może mieć eksploracja: od 180000 do 7200000 ms (od 3 minut do 2 godzin).',
  'The exploration left no report at {report} ({command} ended with {how}). Its output is in the log; exploring with steps or a time limit needs an e2e in the suite whose explore command takes --max-steps and --timeout.':
    'Eksploracja nie zostawiła raportu w {report} ({command} zakończyło się: {t:how}). Jej wynik jest w logu; eksploracja z liczbą kroków albo limitem czasu wymaga w zestawie e2e, którego polecenie explore przyjmuje --max-steps i --timeout.',
  'The verification left no report at {report} (e2e run ended with {how}): {line}': 'Weryfikacja nie zostawiła raportu w {report} (e2e run zakończyło się: {t:how}): {line}',
  'The verification left no report at {report} (e2e run ended with {how}). Its output is in the log.':
    'Weryfikacja nie zostawiła raportu w {report} (e2e run zakończyło się: {t:how}). Jego wynik jest w logu.',
  'exit code {code}': 'kod wyjścia {code}',
  'This run has no finding {key}': 'Ten przebieg nie ma znaleziska {key}',
  "{model} is not one of the models of {provider}, the organization's provider: pick one of them, or leave the model out for its default":
    '{model} nie jest jednym z modeli dostawcy {provider}, którego wybrała organizacja: wybierz jeden z nich albo pomiń model, żeby użyć domyślnego',
  'The secret {name} has no value; leave it out to keep the stored one': 'Sekret {name} nie ma wartości; pomiń go, aby zachować zapisaną',
  '{name} is both a variable and a secret; keep one of them': '{name} jest jednocześnie zmienną i sekretem; zostaw jedno z nich',
  'A project can have at most {max} variables and {same} secrets': 'Projekt może mieć najwyżej {max} zmiennych i {same} sekretów',
  'A project can have at most {max} test accounts': 'Projekt może mieć najwyżej {max} kont testowych',
  '"{name}" cannot name a test account: letters, digits, \'.\', \'_\' and \'-\', at most 64 characters, starting with a letter or a digit':
    '„{name}” nie może być nazwą konta testowego: litery, cyfry, „.”, „_” i „-”, najwyżej 64 znaki, na początku litera albo cyfra',
  // Test accounts with a login and a password of their own (TEAM-89).
  'The login of the test account {name} is one line of at most {max} characters': 'Login konta testowego {name} to jedna linia o długości najwyżej {max} znaków',
  'The password of the test account {name} needs at least {min} characters: e2e refuses a shorter one':
    'Hasło konta testowego {name} musi mieć co najmniej {min} znaków: e2e odrzuca krótsze',
  'The password of the test account {name} can be at most {max} characters': 'Hasło konta testowego {name} może mieć najwyżej {max} znaków',
  'Type the login of the test account {name}': 'Wpisz login konta testowego {name}',
  'Type the password of the test account {name}': 'Wpisz hasło konta testowego {name}',
  '{name} cannot name a secret: a runner gets the login and password of each test account in variables that start with E2E_USER_':
    '{name} nie może być nazwą sekretu: runner dostaje login i hasło każdego konta testowego w zmiennych zaczynających się od E2E_USER_',
  '{name} cannot name a secret: every JavaScript object has a property of that name': '{name} nie może być nazwą sekretu: każdy obiekt JavaScript ma właściwość o tej nazwie',
  'The test accounts {first} and {second} are one account to e2e: rename one of them': 'Konta testowe {first} i {second} to dla e2e jedno konto: zmień nazwę jednego z nich',

  'The recording is on storage node {name}, which cannot be reached now': 'Nagranie jest na węźle przechowywania {name}, z którym nie ma teraz połączenia',
  '{host} cannot be reached over SSH: {why}': 'Nie można połączyć się z {host} przez SSH: {why}',

  // ---- the schedule ----
  '{name} has been deactivated, and the task runs with their permissions; save the task again to run it as yourself':
    'Konto „{t:name}” jest dezaktywowane, a czynność działa z jego uprawnieniami; zapisz czynność ponownie, żeby działała jako Ty',
  '{name} saved this task signed in through single sign-on, which is switched off now; save the task again to run it as yourself':
    'Czynność zapisano w sesji logowania jednokrotnego („{t:name}”), a to logowanie jest teraz wyłączone; zapisz czynność ponownie, żeby działała w Twoim imieniu',
  '{name} can no longer see this project, and the task runs with their permissions; save the task again to run it as yourself':
    '„{t:name}” nie ma już dostępu do tego projektu, a czynność działa z uprawnieniami tej osoby; zapisz czynność ponownie, żeby działała jako Ty',
  'The {which} time has to be written as hours and minutes, like 10:00': 'Godzinę ({t:which}) trzeba zapisać jako godziny i minuty, na przykład 10:00',
  '"{zone}" is not a time zone; write its IANA name, like Europe/Warsaw': '„{zone}” to nie strefa czasowa; podaj jej nazwę IANA, na przykład Europe/Warsaw',
  'The name is longer than {max} characters': 'Nazwa ma więcej niż {max} znaków',
  '"{label}" is required': 'Pole „{t:label}” jest wymagane',
  '"{label}" is longer than {max} characters': 'Pole „{t:label}” ma więcej niż {max} znaków',
  '"{label}" has to be one of its options': 'Pole „{t:label}” musi mieć jedną z dostępnych wartości',
  '"{label}" has to be yes or no': 'Pole „{t:label}” musi mieć wartość tak albo nie',
  '"{label}" has to be a number': 'Pole „{t:label}” musi być liczbą',
  '"{label}" has to be text': 'Pole „{t:label}” musi być tekstem',
  '"{label}": {problem}': '„{t:label}”: {t:problem}',

  // ---- the schedule: what agents can run ----
  'The limit has to be a whole number from 1 to {max}': 'Limit musi być liczbą całkowitą od 1 do {max}',
  'The query cannot be understood: {problem}': 'Zapytanie jest niezrozumiałe: {t:problem}',
  'Nothing started: {skipped} of the issues found already have an unfinished run': 'Niczego nie zlecono: znalezione zadania z niezakończonym zleceniem: {skipped}',
  'Started 1 run: {keys}': 'Utworzono 1 zlecenie: {keys}',
  'Tests of {ref} queued for a runner': 'Testy ({ref}) czekają w kolejce na runner',
  'Tests of {ref} queued for {runner}': 'Testy ({ref}) czekają w kolejce na runner „{runner}”',
  'All {total} tests passed': 'Wszystkie testy przeszły ({total})',
  '{failed} of {total} tests failed, {flaky} flaky': 'Nieudane testy: {failed} z {total}, niestabilne: {flaky}',
  'Started {count} runs: {keys}': 'Utworzone zlecenia ({count}): {keys}',
  'Started 1 run: {keys}; skipped {skipped} with an unfinished run': 'Utworzono 1 zlecenie: {keys}; pominięte zadania z niezakończonym zleceniem: {skipped}',
  'Started {count} runs: {keys}; skipped {skipped} with an unfinished run': 'Utworzone zlecenia ({count}): {keys}; pominięte zadania z niezakończonym zleceniem: {skipped}',
  "This month's spending cap for the server's agent is used up, so the runs wait in the queue. {text}":
    'Miesięczny limit wydatków agenta serwera został wyczerpany, więc zlecenia czekają w kolejce. {t:text}',
  // Explorations and scenario runs on the schedule (TEAM-26).
  'Exploration queued for {runner}': 'Eksploracja czeka w kolejce na runner „{runner}”',
  'Run of {name} queued for a runner': 'Uruchomienie scenariusza „{name}” czeka w kolejce na runner',
  'Run of {name} queued for {runner}': 'Uruchomienie scenariusza „{name}” czeka w kolejce na runner „{runner}”',
  '{total} findings: {issues} issues, {warnings} warnings': 'Znaleziska: {total} (błędy: {issues}, ostrzeżenia: {warnings})',
  '{total} findings: {issues} issues, {warnings} warnings, {lost} more not kept': 'Znaleziska: {total} (błędy: {issues}, ostrzeżenia: {warnings}, niezachowane: {lost})',
  '{passed} of {total} steps passed': 'Udane kroki: {passed} z {total}',
  "{session} is no longer one of the project's test accounts: edit the task and pick another, or no sign-in":
    '{session} nie jest już kontem testowym projektu: edytuj czynność i wybierz inne konto albo bez logowania',
};
