/** Polish for the desktop app's own phrases. Words shared with the web interface come from its dictionary. */
export const polish: Record<string, string> = {
  // the shell
  online: 'połączono',
  offline: 'bez połączenia',
  Reload: 'Wczytaj ponownie',
  Fold: 'Zwiń',
  Unfold: 'Rozwiń',
  'Threads and decisions': 'Wątki i decyzje',
  'To decide': 'Do decyzji',
  'Nothing waits for you.': 'Nic na Ciebie nie czeka.',
  'No thread is working.': 'Żaden wątek nie pracuje.',
  Threads: 'Wątki',
  'No threads yet. Start one from an issue.': 'Nie ma jeszcze wątków. Uruchom pierwszy z zadania.',
  'newest {when}': 'najnowszy {when}',
  'asks a question': 'zadaje pytanie',
  '{count} to decide': 'do decyzji: {count}',

  // my work
  All: 'Wszystko',

  // updates (views/updates.tsx)
  Updates: 'Aktualizacje',
  'TeamHub looks for a newer published release when it starts and when you ask, and installs it only when you click Update. The update is checked against TeamHub’s signing key, then the app restarts; threads that are working stop, as when you quit.':
    'TeamHub szuka nowszego opublikowanego wydania przy starcie i na Twoją prośbę, a instaluje je dopiero po kliknięciu Aktualizuj. Aktualizacja jest sprawdzana kluczem podpisu TeamHuba, po czym aplikacja uruchamia się ponownie; pracujące wątki zatrzymują się, jak przy zamknięciu.',
  'This is TeamHub {version}.': 'To jest TeamHub {version}.',
  'Check for updates': 'Sprawdź aktualizacje',
  'Looking…': 'Szukam…',
  'TeamHub {version} is the newest version.': 'TeamHub {version} to najnowsza wersja.',
  'TeamHub {version} is available': 'Dostępny jest TeamHub {version}',
  'you have {version}': 'masz {version}',
  'Updates are looked for inside the app.': 'Aktualizacji szuka się w aplikacji.',
  'TeamHub was installed here from a .deb or .rpm package, which your system’s package manager updates: download the new package from the release page.':
    'TeamHub jest tu zainstalowany z pakietu .deb lub .rpm, który aktualizuje menedżer pakietów systemu: pobierz nowy pakiet ze strony wydania.',
  Update: 'Aktualizuj',
  'Open the release page': 'Otwórz stronę wydania',
  Later: 'Później',
  'Downloading the update: {done} of {total} MB': 'Pobieranie aktualizacji: {done} z {total} MB',
  'Downloading the update…': 'Pobieranie aktualizacji…',
  'Installing the update; TeamHub restarts when it is done.': 'Instaluję aktualizację; TeamHub uruchomi się ponownie, gdy skończę.',
  'The update could not be installed.': 'Nie udało się zainstalować aktualizacji.',
  'TeamHub starts again as it was in a few seconds.': 'Za kilka sekund TeamHub uruchomi się ponownie w dotychczasowej wersji.',
  'The newest published release offers no update file (latest.json), so there is nothing to update to from here. Its page may still have a newer installer.':
    'Najnowsze opublikowane wydanie nie ma pliku aktualizacji (latest.json), więc nie ma tu do czego zaktualizować. Na jego stronie może być jednak nowszy instalator.',
  'The newest published release has no update for this system. Its page may still have an installer for it.':
    'Najnowsze opublikowane wydanie nie ma aktualizacji dla tego systemu. Na jego stronie może być jednak instalator dla niego.',
  'TeamHub could not reach GitHub to look for updates ({detail}).': 'TeamHub nie mógł połączyć się z GitHubem, by poszukać aktualizacji ({detail}).',
  'The update’s signature does not match TeamHub’s key, so it was not installed ({detail}).':
    'Podpis aktualizacji nie pasuje do klucza TeamHuba, więc nie została zainstalowana ({detail}).',
  'The update failed: {detail}.': 'Aktualizacja nie powiodła się: {detail}.',
  'Look for updates first.': 'Najpierw sprawdź aktualizacje.',
  'This copy of TeamHub was installed by a package; get the new version from its release page.':
    'Ta kopia TeamHuba została zainstalowana z pakietu; pobierz nową wersję ze strony wydania.',
  'The update is being installed already.': 'Aktualizacja już się instaluje.',

  // connecting
  'Connect to your TeamHub': 'Połącz ze swoim TeamHubem',
  'Sign in with the account you use in the browser. The password goes to your server and is kept nowhere; the app gets a token of its own, in the keychain of this computer.':
    'Zaloguj się kontem, którego używasz w przeglądarce. Hasło trafia na Twój serwer i nie jest nigdzie zapisywane; aplikacja dostaje własny token, w pęku kluczy tego komputera.',
  'Other ways to connect': 'Inne sposoby połączenia',
  'Sign in at the tracker instead: the app shows a code, you sign in on the server’s own page and confirm it there, and the app never sees your password.':
    'Zaloguj się w trackerze: aplikacja pokazuje kod, logujesz się na stronie samego serwera i tam go potwierdzasz, a aplikacja nie widzi Twojego hasła.',
  'Sign in at the tracker': 'Zaloguj się w trackerze',
  'Or paste an API token, for a computer where nobody can sign in. Create one in TeamHub under Settings → API tokens; it is kept in the keychain of this computer and nowhere else.':
    'Albo wklej token API, dla komputera, na którym nikt się nie zaloguje. Utwórz go w TeamHubie w Ustawienia → Tokeny API; jest trzymany w pęku kluczy tego komputera i nigdzie indziej.',
  'Sign in and confirm': 'Zaloguj się i potwierdź',
  'Sign in to {server} on the right, then confirm that the page shows this code.': 'Zaloguj się na {server} po prawej, a potem potwierdź, że strona pokazuje ten kod.',
  'Sign in to {server} in the tab that opened, then confirm that the page shows this code.': 'Zaloguj się na {server} w karcie, która się otworzyła, a potem potwierdź, że strona pokazuje ten kod.',
  'Your password stays between you and the server: the app never sees it. Once you confirm, the server hands the app a token of its own, which is kept in the keychain of this computer.':
    'Hasło zostaje między Tobą a serwerem: aplikacja go nie widzi. Gdy potwierdzisz, serwer wyda aplikacji jej własny token, trzymany w pęku kluczy tego komputera.',
  'Waiting for you to confirm…': 'Czekam na Twoje potwierdzenie…',
  'The page is open in a tab of your browser.': 'Strona jest otwarta w karcie przeglądarki.',
  'Server address': 'Adres serwera',
  'API token': 'Token API',
  'Connecting…': 'Łączę…',

  // an issue

  // a thread
  Implement: 'Implementacja',
  Review: 'Przegląd',
  Analyse: 'Analiza',
  Custom: 'Własne polecenie',
  'Makes the change on a branch of its own and commits it locally.': 'Wprowadza zmianę na własnej gałęzi i commituje ją lokalnie.',
  'Reads the change on the branch against the issue. Edits nothing.': 'Czyta zmianę na gałęzi i porównuje z zadaniem. Niczego nie edytuje.',
  'Reads the code and the issue and reports. Changes nothing.': 'Czyta kod i zadanie, po czym zdaje relację. Niczego nie zmienia.',
  'Does what the instructions say.': 'Robi to, co mówią instrukcje.',
  'waiting for a slot': 'czeka na miejsce',
  working: 'pracuje',
  'done|thread': 'gotowy',
  'failed|thread': 'nieudany',
  stopped: 'zatrzymany',
  'Push the branch': 'Wypchnij gałąź',
  'Open a pull request': 'Otwórz pull request',
  'delegated on the web': 'zlecony w przeglądarce',
  'local only': 'tylko lokalnie',
  'The server has no run for this thread, so the web does not show it.': 'Serwer nie ma zlecenia dla tego wątku, więc nie widać go w przeglądarce.',
  'The engine and the model provider its run asked for, chosen when it was ordered.': 'Silnik i dostawca modelu, o które prosi zlecenie tego wątku; wybrane przy zlecaniu.',
  '{count} turns': 'tury: {count}',
  Stop: 'Zatrzymaj',
  Resume: 'Wznów',
  'Push…': 'Wypchnij…',
  'Pull request…': 'Pull request…',
  'Remove working tree': 'Usuń drzewo robocze',
  'Forget this thread': 'Zapomnij ten wątek',
  Removed: 'Usunięto',
  'Remove the working tree?': 'Usunąć drzewo robocze?',
  'The folder {path} is removed. The branch and its commits stay. Git refuses while the tree holds uncommitted changes.':
    'Folder {path} zostanie usunięty. Gałąź i jej commity zostają. Git odmówi, jeśli w drzewie są niezacommitowane zmiany.',
  'Nothing here has happened yet. Each one takes effect only when you approve it.': 'Nic z tego jeszcze się nie stało. Każda pozycja zadziała dopiero po Twoim zatwierdzeniu.',
  Conversation: 'Rozmowa',
  Changes: 'Zmiany',
  Decided: 'Zdecydowane',
  'Nothing decided yet.': 'Nic jeszcze nie zdecydowano.',
  You: 'Ty',
  Error: 'Błąd',
  Agent: 'Agent',
  'The agent asks': 'Agent pyta',
  'working…': 'pracuje…',
  'Answer the question…': 'Odpowiedz na pytanie…',
  'Say something; the thread hears it when its turn ends…': 'Napisz coś; wątek usłyszy to, gdy skończy turę…',
  'Tell the thread what to do next; it continues in the same session…': 'Napisz, co wątek ma zrobić dalej; będzie kontynuował w tej samej sesji…',
  Answer: 'Odpowiedz',
  Send: 'Wyślij',
  'The thread has no working tree (not started yet, or removed).': 'Wątek nie ma drzewa roboczego (jeszcze nie wystartował albo zostało usunięte).',
  'Against {base}': 'Względem {base}',
  '{count} files not committed': 'niezacommitowane pliki: {count}',
  Commits: 'Commity',
  'No commits yet.': 'Nie ma jeszcze commitów.',
  'No changes.': 'Brak zmian.',
  'No text changes.': 'Brak zmian w tekście.',
  binary: 'plik binarny',
  'added|file': 'dodany',
  'not committed': 'niezacommitowany',
  'deleted|file': 'usunięty',
  renamed: 'zmieniona nazwa',
  'changed|file': 'zmieniony',

  // proposals, pushing, pull requests
  'Move {key} to': 'Przenieś {key} do',
  'applied from this app': 'zostanie zastosowane z tej aplikacji',
  'Review and push…': 'Przejrzyj i wypchnij…',
  'Review and open…': 'Przejrzyj i otwórz…',
  Approve: 'Zatwierdź',
  Reject: 'Odrzuć',
  Push: 'Wypchnij',
  Pushed: 'Wypchnięto',
  'Reading what would be pushed…': 'Czytam, co zostałoby wypchnięte…',
  'Exactly this commit is pushed: {commit}. Anything the thread commits after you looked stays here.':
    'Wypchnięty zostanie dokładnie ten commit: {commit}. To, co wątek zacommituje po Twoim obejrzeniu, zostaje tutaj.',
  'Files in the working tree that are not committed, and so not pushed: {count}': 'Pliki w drzewie roboczym, które nie są zacommitowane, więc nie zostaną wypchnięte: {count}',
  'This push needs a second look': 'To wypchnięcie wymaga drugiego spojrzenia',
  'I have looked at these and want to push them': 'Obejrzałem to i chcę to wypchnąć',
  'Pull request opened': 'Pull request otwarty',
  'This branch already has a pull request:': 'Ta gałąź ma już pull request:',
  'Push the branch first: the server does not have the last commit of this thread.': 'Najpierw wypchnij gałąź: serwer nie ma ostatniego commita tego wątku.',
  Title: 'Tytuł',
  'Open the pull request': 'Otwórz pull request',
  'Continue in the browser': 'Dokończ w przeglądarce',
  'The gh command is not installed, so the pull request is finished on GitHub in your browser. Paste its address here afterwards and the thread and its run will show it.':
    'Polecenie gh nie jest zainstalowane, więc pull request dokańczasz na GitHubie w przeglądarce. Wklej potem tutaj jego adres, a wątek i jego zlecenie go pokażą.',
  'Save the address': 'Zapisz adres',
  'Opened it somewhere else already? Paste its address and the thread and its run will show it.': 'Pull request jest już otwarty gdzie indziej? Wklej jego adres, a wątek i jego zlecenie go pokażą.',
  'Address of the pull request': 'Adres pull requesta',

  // a new thread
  'New thread': 'Nowy wątek',
  'The agent works in a git working tree and a branch of its own. Nothing leaves this computer until you approve it.':
    'Agent pracuje we własnym drzewie roboczym gita i na własnej gałęzi. Nic nie opuszcza tego komputera, dopóki tego nie zatwierdzisz.',
  'A key such as WEB-12': 'Klucz, np. WEB-12',
  'What the agent does': 'Co robi agent',
  'Extra instructions': 'Dodatkowe instrukcje',
  'Optional. The issue itself is given to the agent as it is on the server.': 'Opcjonalne. Samo zadanie agent dostaje w takiej postaci, w jakiej jest na serwerze.',
  'Where and with what': 'Gdzie i czym',
  'None mapped for this project': 'Brak przypisanego do tego projektu',
  Model: 'Model',
  Default: 'Domyślny',
  Branch: 'Gałąź',
  'Leave empty for the branch suggested for the issue (feature/KEY-summary). Name an existing branch to continue it.':
    'Zostaw puste, żeby użyć gałęzi sugerowanej dla zadania (feature/KLUCZ-tytuł). Podaj istniejącą gałąź, żeby ją kontynuować.',
  'No local repository is mapped to project {project}.': 'Projekt {project} nie ma przypisanego lokalnego repozytorium.',
  'Map one': 'Przypisz',
  'Starting…': 'Uruchamiam…',
  'Start the thread': 'Uruchom wątek',

  // repositories
  'A thread works in a clone on this computer. Tie each project to the folder of its clone; the main checkout is never touched, every thread gets a working tree of its own beside it.':
    'Wątek pracuje w klonie na tym komputerze. Przypisz każdemu projektowi folder jego klonu; głównego checkoutu nikt nie rusza, każdy wątek dostaje obok własne drzewo robocze.',
  clean: 'czyste',
  '{count} changed': 'zmienione: {count}',
  'origin is another repository': 'origin to inne repozytorium',
  'Remove the mapping (the folder stays)': 'Usuń przypisanie (folder zostaje)',
  'default branch': 'gałąź domyślna',
  'checked out': 'wybrana',
  '{count} working trees': 'drzewa robocze: {count}',
  '(detached)': '(bez gałęzi)',
  'thread #{id}': 'wątek #{id}',
  'not a thread of this app': 'nie jest wątkiem tej aplikacji',
  'The folder with your clone of {repo}': 'Folder z Twoim klonem {repo}',
  'The folder with your clone': 'Folder z Twoim klonem',
  'Map a folder': 'Przypisz folder',
  mapped: 'przypisane',
  'Choose the folder…': 'Wybierz folder…',
  'No repository is connected to this project on the server. You can still map a clone; its origin is then not checked.':
    'Na serwerze do tego projektu nie podłączono repozytorium. Klon możesz przypisać mimo to; jego origin nie jest wtedy sprawdzany.',
  'origin is {url}, default branch {branch}': 'origin to {url}, gałąź domyślna {branch}',
  'Use this folder': 'Użyj tego folderu',
  'Clone…': 'Sklonuj…',
  'Cloning…': 'Klonowanie…',
  'Clone the repository with your own git sign-in, then map the clone': 'Sklonuj repozytorium, korzystając z własnego logowania git, a potem przypisz klon',
  'The folder to clone {repo} into (it gets a new folder named after the repository)': 'Folder, do którego sklonować {repo} (powstanie w nim nowy folder o nazwie repozytorium)',
  'Cloned and mapped': 'Sklonowano i przypisano',
  'Cloning {repo}; a large repository takes a while.': 'Klonowanie {repo}; duże repozytorium wymaga chwili.',
  // the repositories folder (TEAM-119)
  'Repositories folder': 'Folder repozytoriów',
  'found in {folder}': 'znalezione w {folder}',
  'The repositories folder has several clones of {repo}; choose the one to use.': 'W folderze repozytoriów jest kilka klonów {repo}; wybierz ten, którego użyć.',
  'Clone the repository into {folder} with your own git sign-in, then map the clone':
    'Sklonuj repozytorium do {folder}, korzystając z własnego logowania git, a potem przypisz klon',
  'Clone elsewhere…': 'Sklonuj gdzie indziej…',
  Rescan: 'Przeszukaj ponownie',
  'Look for clones in the repositories folder now': 'Poszukaj teraz klonów w folderze repozytoriów',
  'No repositories folder. Set one in Settings to have the clones in it found, and new clones put there.':
    'Brak folderu repozytoriów. Ustaw go w Ustawieniach, a klony w nim zostaną znalezione, a nowe klony trafią właśnie tam.',
  'The folder your clones are in': 'Folder, w którym są Twoje klony',
  'The folder you keep your clones in, e.g. ~/Projects. A clone directly inside it whose origin is a repository connected to a project is mapped to that project, and Clone… clones into it. A folder you chose yourself always wins.':
    'Folder, w którym trzymasz swoje klony, np. ~/Projects. Klon leżący bezpośrednio w nim, którego origin to repozytorium podłączone do projektu, zostaje przypisany do tego projektu, a Sklonuj… klonuje właśnie do niego. Folder wybrany przez Ciebie zawsze ma pierwszeństwo.',
  Clear: 'Wyczyść',

  // settings
  Connection: 'Połączenie',
  'The copy of the server’s data on this computer is encrypted; its key and the API token are in the system keychain.':
    'Kopia danych serwera na tym komputerze jest zaszyfrowana; jej klucz i token API są w systemowym pęku kluczy.',
  'This computer has no keychain the app can use, so the copy of the server’s data is not kept between runs.':
    'Ten komputer nie ma pęku kluczy, z którego aplikacja może skorzystać, więc kopia danych serwera nie jest przechowywana między uruchomieniami.',
  'Disconnect from the server?': 'Odłączyć od serwera?',
  'The token is removed from the keychain, and on the server too when the app got it by signing in here. The stored copy of the server’s data is deleted. Threads, working trees and repositories stay.':
    'Token jest usuwany z pęku kluczy, a także na serwerze, jeśli aplikacja dostała go przez logowanie w oknie. Zapisana kopia danych serwera jest kasowana. Wątki, drzewa robocze i repozytoria zostają.',
  Runner: 'Runner',
  'this server has no agent runs': 'ten serwer nie obsługuje zleceń dla agentów',
  'last seen by the server {when}': 'serwer widział go {when}',
  'As a runner this computer takes the work delegated to an AI agent on the web, for projects that have a repository mapped here, while the app is open.':
    'Jako runner ten komputer podejmuje pracę zleconą agentowi AI w przeglądarce, dla projektów z przypisanym tu repozytorium, dopóki aplikacja jest otwarta.',
  'Take runs delegated on the web': 'Podejmuj zlecenia z przeglądarki',
  'Name shown on the web': 'Nazwa widoczna w przeglądarce',
  'Threads working at once': 'Wątki pracujące naraz',
  'The rest wait their turn.': 'Pozostałe czekają na swoją kolej.',
  'shell sandbox available': 'piaskownica powłoki dostępna',
  // Codex on the person's own sign-in (TEAM-100)
  'signed in': 'zalogowany',
  'not signed in': 'niezalogowany',
  'Sign in to Codex with your ChatGPT account to run Codex (ChatGPT) on this computer. The sign-in is kept in the app’s own folder, not in your ~/.codex; each thread gets a copy for its turn alone, deleted when the turn ends.':
    'Zaloguj się do Codex kontem ChatGPT, aby uruchamiać Codex (ChatGPT) na tym komputerze. Dane logowania są przechowywane we własnym folderze aplikacji, nie w Twoim ~/.codex; każdy wątek dostaje ich kopię tylko na swoją turę i jest ona usuwana, gdy tura się kończy.',
  'Finish signing in in your browser.': 'Dokończ logowanie w przeglądarce.',
  'Open the sign-in page': 'Otwórz stronę logowania',
  'Sign in to Codex': 'Zaloguj do Codex',
  'Codex (ChatGPT) cannot run on this computer: it needs the Codex CLI {version} and a shell sandbox.':
    'Codex (ChatGPT) nie może działać na tym komputerze: potrzebuje Codex CLI w wersji {version} i piaskownicy powłoki.',
  // why Codex cannot run, as the core says it (TEAM-117)
  'Codex (ChatGPT) becomes available when the agent runtime is ready: TeamHub is downloading it now.':
    'Codex (ChatGPT) będzie dostępny, gdy środowisko agenta będzie gotowe: TeamHub właśnie je pobiera.',
  'Codex (ChatGPT) cannot run on this computer yet: its helper comes with the agent runtime, which is not ready. Download the agent runtime from the tray menu.':
    'Codex (ChatGPT) nie może jeszcze działać na tym komputerze: jego proces pomocniczy przychodzi ze środowiskiem agenta, które nie jest gotowe. Pobierz środowisko agenta z menu w zasobniku.',
  'Codex (ChatGPT) cannot run on this computer: its helper (codex-main.ts) is not beside the script of the agent’s helper.':
    'Codex (ChatGPT) nie może działać na tym komputerze: jego procesu pomocniczego (codex-main.ts) nie ma obok skryptu procesu pomocniczego agenta.',
  'Codex (ChatGPT) cannot run on this computer: there is no working shell sandbox here, and Codex reads and writes only through one.':
    'Codex (ChatGPT) nie może działać na tym komputerze: nie ma tu działającej piaskownicy powłoki, a Codex czyta i zapisuje tylko przez nią.',
  'Codex (ChatGPT) cannot run on this computer: the Codex CLI is not installed. Install version {version} with npm install --global @openai/codex@{version}, then restart TeamHub.':
    'Codex (ChatGPT) nie może działać na tym komputerze: Codex CLI nie jest zainstalowany. Zainstaluj wersję {version} poleceniem npm install --global @openai/codex@{version}, a potem uruchom TeamHub ponownie.',
  'Codex (ChatGPT) cannot run on this computer: the Codex CLI at {cli} is version {found}, and TeamHub needs {version}. Install it with npm install --global @openai/codex@{version}, then restart TeamHub.':
    'Codex (ChatGPT) nie może działać na tym komputerze: Codex CLI w {cli} ma wersję {found}, a TeamHub potrzebuje {version}. Zainstaluj ją poleceniem npm install --global @openai/codex@{version}, a potem uruchom TeamHub ponownie.',
  'Codex (ChatGPT) cannot run on this computer: the Codex CLI at {cli} gave no version number, and TeamHub needs {version}. Install it with npm install --global @openai/codex@{version}, then restart TeamHub.':
    'Codex (ChatGPT) nie może działać na tym komputerze: Codex CLI w {cli} nie podał numeru wersji, a TeamHub potrzebuje wersji {version}. Zainstaluj ją poleceniem npm install --global @openai/codex@{version}, a potem uruchom TeamHub ponownie.',
  'Codex (ChatGPT) cannot run on this computer: the Codex CLI at {cli} did not tell its version ({detail}).':
    'Codex (ChatGPT) nie może działać na tym komputerze: Codex CLI w {cli} nie podał swojej wersji ({detail}).',
  'Sign in to Codex again': 'Zaloguj do Codex ponownie',
  'Sign out of Codex': 'Wyloguj z Codex',
  'Usage limit reached: explorations and Codex threads resume at {time}.': 'Osiągnięto limit użycia: eksploracje i wątki Codex wznowią się o {time}.',
  'Resume now': 'Wznów teraz',
  'Claude subscription for explorations: {state}': 'Subskrypcja Claude do eksploracji: {state}',
  'checking…': 'sprawdzanie…',
  'limited until {time}': 'limit do {time}',
  'available ({plan})': 'dostępna ({plan})',
  'Sign out of Codex?': 'Wylogować z Codex?',
  'The app’s copy of your Codex sign-in is deleted, and this computer stops offering Codex (ChatGPT) to runs. Threads working now finish their turn.':
    'Kopia Twoich danych logowania do Codex w aplikacji zostanie usunięta, a ten komputer przestanie oferować uruchomieniom Codex (ChatGPT). Wątki, które teraz pracują, dokończą swoją turę.',
  'no shell sandbox here': 'brak piaskownicy powłoki',
  'Default model': 'Model domyślny',
  'Turns per run': 'Tury na jedno uruchomienie',
  'Node command': 'Polecenie Node',
  'Runs the helper that talks to the Claude Agent SDK. Takes effect after a restart.': 'Uruchamia proces pomocniczy, który rozmawia z Claude Agent SDK. Działa po restarcie.',
  'Give threads a shell even where the system cannot confine it': 'Daj wątkom powłokę także tam, gdzie system nie potrafi jej ograniczyć',
  'Where the operating system has a sandbox, a thread’s shell has no network and can write only inside its working tree. Where it has none, threads work without a shell unless you allow it here; then only the deny list stands between the agent and this computer. Takes effect after a restart.':
    'Gdzie system operacyjny ma piaskownicę, powłoka wątku nie ma sieci i może pisać tylko w swoim drzewie roboczym. Gdzie jej nie ma, wątki pracują bez powłoki, chyba że pozwolisz na nią tutaj; wtedy między agentem a tym komputerem stoi już tylko lista odmów. Działa po restarcie.',

  // the first view
  // runners, tests, and work carried out elsewhere (docs/runners.md)
  'This computer': 'Ten komputer',
  'shared service': 'usługa wspólna',
  'Any runner that fits': 'Dowolny pasujący runner',
  'Where it is carried out': 'Gdzie jest wykonywane',
  Where: 'Gdzie',
  'Open on the web': 'Otwórz w przeglądarce',
  'Cancelling…': 'Anulowanie…',
  'A comment on the issue': 'Komentarz do zadania',
  'A status change': 'Zmiana statusu',
  'A change to the issue': 'Zmiana w zadaniu',
  'A new issue': 'Nowe zadanie',
  'Logged work': 'Zapisany czas pracy',
  'Decided in the app of the computer that carries this run out, where the changes can be looked at.':
    'Decyzja zapada w aplikacji na komputerze, który wykonuje to zlecenie, gdzie można obejrzeć zmiany.',
  'waits for a runner': 'czeka na runner',
  'Carried out elsewhere; this app only follows it.': 'Wykonywane gdzie indziej; ta aplikacja tylko to śledzi.',
  Proposals: 'Propozycje',
  'What the agent said and did': 'Co agent powiedział i zrobił',
  'Nothing yet.': 'Jeszcze nic.',
  'On this computer: the agent works here, in a working tree of its own, with your own model sign-in.':
    'Na tym komputerze: agent pracuje tutaj, we własnym drzewie roboczym, na Twoim własnym koncie modelu.',
  'On another runner: nothing runs on this computer, and its pushes and pull requests are decided where that runner says.':
    'Na innym runnerze: nic nie działa na tym komputerze, a o jego wypchnięciach i pull requestach decyduje się tam, gdzie wskazuje ten runner.',
  'Send the work': 'Wyślij pracę',
  'Run test suites on this computer': 'Uruchamiaj zestawy testów na tym komputerze',
  'Also take the team’s queued test jobs': 'Bierz też zadania testów z kolejki zespołu',
  'Running a suite is running a repository’s code on this computer, so by default it happens only for the jobs you send here by name. A job gets a folder of its own and only the variables its project’s test settings list; where the system has a sandbox it can write nowhere else and cannot read your keys.':
    'Uruchomienie zestawu to uruchomienie kodu repozytorium na tym komputerze, więc domyślnie dzieje się to tylko dla zadań, które wyślesz tutaj po nazwie. Zadanie dostaje własny folder i tylko zmienne z ustawień testów projektu; gdzie system ma piaskownicę, nie może pisać nigdzie indziej ani czytać Twoich kluczy.',
  // the tracker: the server's web interface in the window
  Tracker: 'Tracker',
  Back: 'Wstecz',
  Forward: 'Dalej',
  'Hide threads': 'Ukryj wątki',
  'Show threads': 'Pokaż wątki',
  'Open TeamHub in a tab': 'Otwórz TeamHub w karcie',
  'Inside the app this place shows the web interface of your TeamHub: board, backlog, issues, the knowledge base. A browser cannot show one site inside another, so open it in a tab.':
    'W aplikacji to miejsce pokazuje interfejs webowy Twojego TeamHuba: tablicę, backlog, zadania, bazę wiedzy. Przeglądarka nie pokaże jednej strony wewnątrz drugiej, więc otwórz go w karcie.',
  'The server cannot be reached': 'Serwer jest nieosiągalny',
  'Try again': 'Spróbuj ponownie',
  'The server cannot be reached, so its pages cannot be shown. Threads keep working on this computer.':
    'Nie można połączyć się z serwerem, więc jego stron nie da się pokazać. Wątki dalej działają na tym komputerze.',
  'A thread is an agent working on one issue, in a working tree of its own on this computer.': 'Wątek to praca agenta nad jednym zadaniem, we własnym katalogu roboczym na tym komputerze.',
  Appearance: 'Wygląd',
  Dark: 'Ciemny',
  Light: 'Jasny',
  'No thread matches.': 'Żaden wątek nie pasuje.',
  Theme: 'Motyw',
  Views: 'Widoki',
  'Waiting for you': 'Czekają na Ciebie',
  'At work': 'Pracują',
  Recordings: 'Nagrania',
  'Also send recordings to the server': 'Wysyłaj też nagrania na serwer',
  'Recordings of test jobs stay in the app’s data folder. A lighter copy of each goes to the server too, so the run can be watched there; these jobs have recordings only on this computer.':
    'Nagrania jobów testowych zostają w katalogu danych aplikacji. Lżejsza kopia każdego trafia też na serwer, żeby run dało się tam obejrzeć; te joby mają nagrania tylko na tym komputerze.',
  'Every recording on this computer is on the server too.': 'Każde nagranie z tego komputera jest też na serwerze.',
  'Job {id}: {count} recordings, {size} MB': 'Job {id}: nagrania: {count}, {size} MB',
  'Send recordings to the server': 'Wyślij nagrania na serwer',
  'Send all of them': 'Wyślij wszystkie',
};
