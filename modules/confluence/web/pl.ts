/** Polish for the Confluence import's phrases. */
export const polish: Record<string, string> = {
  // connection
  Connection: 'Połączenie',
  'The address and one token for the whole organization. The token is stored encrypted and never shown again; imports can read whatever its account can read in Confluence.':
    'Adres i jeden token dla całej organizacji. Token jest przechowywany w postaci zaszyfrowanej i nigdy więcej nie jest pokazywany; importy mogą odczytać to, co w Confluence może odczytać jego konto.',
  'Confluence address': 'Adres Confluence',
  'Cloud: https://your-site.atlassian.net/wiki (with /wiki). Server and Data Center: the address people open, with its context path.':
    'Cloud: https://twoja-witryna.atlassian.net/wiki (z /wiki). Server i Data Center: adres, który otwierają ludzie, razem ze ścieżką kontekstu.',
  'Cloud: the e-mail of the account the API token belongs to. Leave empty for a personal access token (Server, Data Center).':
    'Cloud: e-mail konta, do którego należy token API. Zostaw puste dla osobistego tokenu dostępu (Server, Data Center).',
  Token: 'Token',
  'A token ending in {hint} is stored. Leave blank to keep it.': 'Zapisany jest token kończący się na {hint}. Zostaw puste, żeby go zachować.',
  'No token is stored.': 'Nie zapisano tokenu.',
  'Test connection': 'Sprawdź połączenie',
  'Testing…': 'Sprawdzam…',
  'Save first: the test uses what is stored': 'Najpierw zapisz: sprawdzane jest to, co zapisane',
  'It works.': 'Działa.',
  'It does not work.': 'Nie działa.',
  'Remove token': 'Usuń token',
  'Token removed': 'Token usunięty',
  'Atlassian connection': 'Połączenie z Atlassianem',
  'Remove the unused token': 'Usuń nieużywany token',
  'Use Confluence Server or Data Center instead': 'Użyj zamiast tego Confluence Server lub Data Center',
  'Once an address and a personal access token are saved, Confluence is reached there, not through the Atlassian connection.':
    'Po zapisaniu adresu i osobistego tokenu dostępu Confluence jest odczytywane spod tego adresu, a nie przez połączenie z Atlassianem.',
  'The address people open, with its context path.': 'Adres, który otwierają ludzie, razem ze ścieżką kontekstu.',
  'Personal access token': 'Osobisty token dostępu',
  "Confluence Cloud can go through the organization's Atlassian connection instead of an API token; once it is connected, the token is no longer used.":
    'Confluence Cloud może działać przez połączenie organizacji z Atlassianem zamiast tokenu API; po połączeniu token przestaje być używany.',
  "Confluence Cloud goes through the organization's Atlassian connection, to {site}. The address, e-mail and token are not used.":
    'Confluence Cloud działa przez połączenie organizacji z Atlassianem, z witryną {site}. Adres, e-mail i token nie są używane.',
  'An owner still has to choose the Atlassian site of this organization. Until then nothing is read from Confluence.':
    'Właściciel musi jeszcze wybrać witrynę Atlassiana dla tej organizacji. Do tego czasu nic nie jest odczytywane z Confluence.',
  'The connection to Atlassian has stopped working. Until an owner connects it again, nothing is read from Confluence; the API token is not used instead.':
    'Połączenie z Atlassianem przestało działać. Dopóki właściciel nie połączy go ponownie, nic nie jest odczytywane z Confluence; token API nie jest używany zamiast niego.',
  "Reconnect to Atlassian to grant {scopes}: the organization's connection was made before Confluence needed them. Until then Confluence Cloud uses the address, e-mail and token below.":
    'Połącz się ponownie z Atlassianem, aby przyznać {scopes}: połączenie organizacji powstało, zanim Confluence ich potrzebowało. Do tego czasu Confluence Cloud używa adresu, e-maila i tokenu poniżej.',
  "Reconnect to Atlassian to grant {scopes}: the organization's connection was made before Confluence needed them. Until then nothing is read from Confluence.":
    'Połącz się ponownie z Atlassianem, aby przyznać {scopes}: połączenie organizacji powstało, zanim Confluence ich potrzebowało. Do tego czasu nic nie jest odczytywane z Confluence.',

  // import
  'Import a space': 'Importuj przestrzeń',
  'Copies the pages of a Confluence space into a knowledge base space as a read-only mirror. Running it again later brings the copy up to date.':
    'Kopiuje strony przestrzeni Confluence do przestrzeni bazy wiedzy jako kopię tylko do odczytu. Ponowne uruchomienie później aktualizuje kopię.',
  'Connect the organization to Atlassian, or store the address and a token above first.': 'Połącz organizację z Atlassianem albo najpierw zapisz powyżej adres i token.',
  'Reload spaces': 'Wczytaj przestrzenie ponownie',
  'Asking Confluence for its spaces…': 'Pytam Confluence o przestrzenie…',
  'Confluence space': 'Przestrzeń Confluence',
  'Choose a space…': 'Wybierz przestrzeń…',
  'Into the space with the key': 'Do przestrzeni o kluczu',
  'Created if it does not exist. 2–10 letters and digits. A space that is not a Confluence import is never overwritten.':
    'Zostanie utworzona, jeśli nie istnieje. 2–10 liter i cyfr. Przestrzeń, która nie jest importem z Confluence, nigdy nie zostanie nadpisana.',
  'Only under the page with this id (optional)': 'Tylko pod stroną o tym identyfikatorze (opcjonalnie)',
  'The number in the address of the page in Confluence. Empty imports the whole space.': 'Liczba z adresu strony w Confluence. Puste pole importuje całą przestrzeń.',
  'Leave out (optional)': 'Pomiń (opcjonalnie)',
  'One page per line, by title or by id. Everything under such a page is left out too.': 'Jedna strona w wierszu, tytuł albo identyfikator. Wszystko pod taką stroną też zostanie pominięte.',
  Import: 'Importuj',
  'Importing…': 'Importuję…',
  'Importing {key}…': 'Importuję {key}…',
  'Every page is fetched and converted inside this one request, so this can take a while for a large space. Keep this tab open.':
    'Każda strona jest pobierana i przekształcana w ramach tego jednego żądania, więc przy dużej przestrzeni może to chwilę potrwać. Nie zamykaj tej karty.',
  'Import finished': 'Import zakończony',
  'Imported into': 'Zaimportowano do',

  // report
  '{count} created': 'utworzone: {count}',
  '{count} updated': 'zaktualizowane: {count}',
  '{count} unchanged': 'bez zmian: {count}',
  '{count} skipped': 'pominięte: {count}',
  '{count} gone from Confluence': 'nie ma już w Confluence: {count}',
  '{count} failed': 'nieudane: {count}',
  'Excluded pages with everything under them, and pages detached or deleted here': 'Strony wykluczone razem ze wszystkim pod nimi oraz strony odłączone lub usunięte tutaj',
  'The space has no pages.': 'Przestrzeń nie ma stron.',
  'Pages that could not be stored': 'Strony, których nie udało się zapisać',
  '(no title)': '(bez tytułu)',
  'Pages Confluence no longer has (kept here as they are)': 'Strony, których nie ma już w Confluence (tutaj zostają bez zmian)',

  // imports
  'Imported spaces': 'Zaimportowane przestrzenie',
  'Nothing has been imported yet.': 'Niczego jeszcze nie zaimportowano.',
  'from the Confluence space {key}': 'z przestrzeni Confluence {key}',
  'under page {id}': 'pod stroną {id}',
  'leaving out: {list}': 'z pominięciem: {list}',
  'Sync now': 'Synchronizuj teraz',
  'Syncing…': 'Synchronizuję…',
  'Syncing {key}…': 'Synchronizuję {key}…',
  '{key} is up to date': '{key} jest aktualna',
  'Last synced {when}': 'Ostatnia synchronizacja: {when}',
  'Never synced': 'Jeszcze nie synchronizowano',
  // two-way sync
  '{count} sent to Confluence': '{count} wysłanych do Confluence',
  '{count} in conflict': '{count} w konflikcie',
  '{count} not sent': '{count} niewysłanych',
  'Pages changed both here and in Confluence (neither side was overwritten)': 'Strony zmienione i tutaj, i w Confluence (żadna strona nie została nadpisana)',
  'Pages whose edits were not sent, or that were not created in Confluence': 'Strony, których zmian nie wysłano albo których nie utworzono w Confluence',
  '{count} created in Confluence': 'utworzone w Confluence: {count}',
  '{count} moved to the Confluence trash': 'przeniesione do kosza w Confluence: {count}',
  'Pages made here are created in Confluence under the page they sit under; a page deleted here goes to the Confluence trash only when the person deleting it asks for that.':
    'Strony utworzone tutaj powstają w Confluence pod stroną, pod którą tu leżą; strona usunięta tutaj trafia do kosza w Confluence tylko wtedy, gdy usuwający o to poprosi.',
  'Two-way sync is on for {key}; pages open for editing at the next sync': 'Synchronizacja dwustronna jest włączona dla {key}; strony będzie można edytować po następnej synchronizacji',
  'Two-way sync is off for {key}': 'Synchronizacja dwustronna jest wyłączona dla {key}',
  'A sync fetches the space again: new pages are added, changed ones get a new version, unchanged and detached ones are left alone. With two-way sync, edits made here go to Confluence first, only on top of the version they started from.':
    'Synchronizacja pobiera przestrzeń ponownie: nowe strony są dodawane, zmienione dostają nową wersję, niezmienione i odłączone zostają nietknięte. Przy synchronizacji dwustronnej najpierw do Confluence trafiają zmiany wprowadzone tutaj, i to tylko na wersję, od której się zaczęły.',
  'Two-way sync: pages can be edited here, and a sync sends the edits to Confluence. Pages Confluence formats in ways the wiki cannot keep, or with attachments, stay read-only. Moves and renames are not sent.':
    'Synchronizacja dwustronna: strony można edytować tutaj, a synchronizacja wysyła zmiany do Confluence. Strony z formatowaniem, którego baza wiedzy nie zachowa, albo z załącznikami pozostają tylko do odczytu. Przeniesienia i zmiany tytułów nie są wysyłane.',
  // letting go of Confluence, and the New space dialog (TEAM-65)
  'Let go of Confluence': 'Zerwij powiązanie z Confluence',
  'Let go of Confluence for {key}?': 'Zerwać powiązanie {key} z Confluence?',
  'The space and its pages stay here as ordinary ones that anybody who may edit them can edit, and nothing is read from Confluence or sent there again. This cannot be undone.':
    'Przestrzeń i jej strony zostają tutaj jako zwykłe, które może edytować każdy, kto ma do tego prawo, a z Confluence nic już nie jest pobierane ani tam wysyłane. Tego nie da się cofnąć.',
  '{key} no longer has any tie to Confluence': '{key} nie jest już powiązana z Confluence',
  'Keep the space as an ordinary one, with no tie to Confluence': 'Zachowaj przestrzeń jako zwykłą, bez powiązania z Confluence',
  'From Confluence': 'Z Confluence',
  'A space of Confluence’s with its page tree, copied once or kept in sync.': 'Przestrzeń z Confluence z drzewem stron, skopiowana jednorazowo albo synchronizowana.',
  'Asking Confluence…': 'Pytam Confluence…',
  'Confluence is not connected yet: connect the organization to Atlassian, or store an address and a token in the Confluence settings first.':
    'Confluence nie jest jeszcze połączone: najpierw połącz organizację z Atlassianem albo zapisz adres i token w ustawieniach Confluence.',
  'Connect Confluence': 'Połącz Confluence',
  Key: 'Klucz',
  'Of the new space: 2–10 letters and digits, starting with a letter.': 'Nowej przestrzeni: od 2 do 10 liter i cyfr, zaczyna się od litery.',
  Afterwards: 'Co potem',
  'Copy once': 'Skopiuj jednorazowo',
  'When the pages are copied, the space has no tie to Confluence: its pages are ordinary ones, and nothing is read from there or sent there again.':
    'Po skopiowaniu stron przestrzeń nie jest powiązana z Confluence: jej strony są zwykłymi stronami, a z Confluence nic już nie jest pobierane ani tam wysyłane.',
  'Keep in sync': 'Synchronizuj',
  'Two-way sync: pages can be edited here, and a sync in the Confluence settings sends the edits there and brings its changes here. Pages Confluence formats in ways the wiki cannot keep stay read-only.':
    'Synchronizacja dwustronna: strony można edytować tutaj, a synchronizacja w ustawieniach Confluence wysyła tam zmiany i przynosi tutaj zmiany z Confluence. Strony z formatowaniem, którego baza wiedzy nie zachowa, pozostają tylko do odczytu.',
  'Copy {key} from Confluence': 'Skopiuj {key} z Confluence',
  'Import {key} and keep it in sync': 'Zaimportuj {key} i synchronizuj',
  '{key} is copied from Confluence': '{key} skopiowano z Confluence',
  '{key} is kept in sync with Confluence': '{key} jest synchronizowana z Confluence',
  'Some pages could not be copied, so the space stays tied to Confluence: sync it in the Confluence settings to bring them, then let go of Confluence there.':
    'Części stron nie udało się skopiować, więc przestrzeń pozostaje powiązana z Confluence: zsynchronizuj ją w ustawieniach Confluence, żeby je pobrać, a potem zerwij tam powiązanie z Confluence.',
  'Open the space': 'Otwórz przestrzeń',
};
