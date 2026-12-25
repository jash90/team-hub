/** Polish for the GitLab module's phrases. */
export const polish: Record<string, string> = {
  // The organization's settings.
  Connection: 'Połączenie',
  'Merge requests, branches and commits are read every 10 minutes. They are shown on the issues they mention and move them by the rules of each project. Nothing is written to GitLab.':
    'Merge requesty, gałęzie i commity są odczytywane co 10 minut. Są pokazywane przy zadaniach, których klucze zawierają, i przenoszą je zgodnie z regułami projektu. W GitLabie nic nie jest zapisywane.',
  'An administrator of any project here can connect every GitLab project this token reaches, and everybody in their project then sees its merge requests, branches and commits. Use the token of an account made for this, a member only of the projects you want to show.':
    'Administrator dowolnego projektu może tu podłączyć każdy projekt GitLaba, do którego sięga ten token, a merge requesty, gałęzie i commity zobaczą wtedy wszyscy w jego projekcie. Użyj tokenu osobnego konta, które należy tylko do projektów, które chcesz pokazać.',
  'GitLab address': 'Adres GitLaba',
  'https://gitlab.com, or the address of your own GitLab.': 'https://gitlab.com albo adres własnego GitLaba.',
  'Access token': 'Token dostępu',
  'With the scope read_api. It is kept encrypted and never shown again. GitLab’s tokens expire, usually after a year at most; enter a new one here before that.':
    'Z zakresem read_api. Jest przechowywany zaszyfrowany i nigdy więcej nie jest pokazywany. Tokeny GitLaba wygasają, zwykle najpóźniej po roku; wpisz tu wcześniej nowy.',
  'A token ending in {hint} is stored, encrypted. Enter a new one to replace it.': 'Zapisany jest zaszyfrowany token kończący się na {hint}. Wpisz nowy, aby go zastąpić.',
  'Connect GitLab': 'Połącz z GitLabem',
  'GitLab connected': 'Połączono z GitLabem',
  'Remove token': 'Usuń token',
  'Remove the GitLab token?': 'Usunąć token GitLaba?',
  'GitLab is no longer read. What was read so far stays, and so do the connected projects, until somebody disconnects them.':
    'GitLab nie będzie już odczytywany. To, co odczytano do tej pory, zostaje, podobnie jak podłączone projekty, dopóki ktoś ich nie odłączy.',
  'Connected as {name}.': 'Połączono jako {name}.',
  'The token expires on {date}.': 'Token wygasa {date}.',
  'Connected projects: {count}.': 'Podłączone projekty: {count}.',
  'GitLab is not read until you enter a new token.': 'GitLab nie będzie odczytywany, dopóki nie wpiszesz nowego tokenu.',
  'GitLab is asked too often and wants a pause: it is read again after {when}.': 'GitLab dostaje za dużo zapytań i prosi o przerwę: kolejny odczyt będzie po {when}.',

  // A project's settings.
  'Only a project administrator connects projects of GitLab.': 'Projekty z GitLaba podłącza tylko administrator projektu.',
  'Projects on GitLab': 'Projekty w GitLabie',
  'Their merge requests, branches and commits are linked to issues by key: {key}-12 in a branch name, a commit message or a merge request title. They are read every 10 minutes, and what happens after a project is connected moves issues by the rules in Project settings → Code.':
    'Ich merge requesty, gałęzie i commity są łączone z zadaniami po kluczu: {key}-12 w nazwie gałęzi, opisie commita albo tytule merge requesta. Są odczytywane co 10 minut, a to, co wydarzy się po podłączeniu projektu, przenosi zadania zgodnie z regułami w Ustawienia projektu → Kod.',
  'synced {when}': 'synchronizacja {when}',
  'being read for the first time': 'pierwszy odczyt w toku',
  'Disconnect {name}': 'Odłącz {name}',
  Disconnect: 'Odłącz',
  'Its branches, commits and merge requests disappear from this project and its issues. Nothing changes on GitLab.':
    'Jego gałęzie, commity i merge requesty znikną z tego projektu i jego zadań. W GitLabie nic się nie zmieni.',
  'No project of GitLab connected yet.': 'Nie podłączono jeszcze żadnego projektu z GitLaba.',
  'The organization is not connected to a GitLab.': 'Organizacja nie jest połączona z GitLabem.',
  'Connect it in Settings → GitLab': 'Połącz ją w Ustawienia → GitLab',
  'An owner of the organization connects it in Settings → GitLab.': 'Łączy ją właściciel organizacji w Ustawienia → GitLab.',
  'group/project': 'grupa/projekt',
  'Show projects on GitLab': 'Pokaż projekty w GitLabie',
  '{shown} of {count} projects shown. Type to find the others.': 'Pokazano {shown} z {count} projektów. Wpisz nazwę, aby znaleźć pozostałe.',
  'Nothing found. The account of the token has to be a member of the project on GitLab.': 'Nic nie znaleziono. Konto, do którego należy token, musi należeć do projektu w GitLabie.',
  'Project connected': 'Projekt podłączony',
  'This project is connected to a project here already.': 'Ten projekt jest już podłączony do któregoś z projektów tutaj.',
};
