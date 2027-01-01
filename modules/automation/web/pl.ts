/** Polish for the phrases of the "Automation" module; the key is the English text. */
export const polish: Record<string, string> = {
  'Awaiting delivery': 'Oczekuje na wysyłkę',
  'Webhook not configured': 'Nie skonfigurowano odbiorcy',
  'Webhook cancelled': 'Wysyłka anulowana',
  'Invalid webhook payload': 'Nieprawidłowa treść powiadomienia',
  'Webhook delivery failed': 'Nie udało się dostarczyć powiadomienia',
  'Webhook destination refused': 'Niedozwolony odbiorca powiadomienia',
  Webhook: 'Webhook',
  'Approved project endpoint': 'Zatwierdzony odbiorca projektu',
  'Send issue key, status and priority to the approved project endpoint': 'Wyślij klucz, status i priorytet zadania do zatwierdzonego odbiorcy projektu',
  Automation: 'Automatyzacja',
  'Rules change an issue by themselves when something happens to it. A rule never sets off another rule, and what comes from Jira sets off none.':
    'Reguły same zmieniają zadanie, gdy coś się z nim dzieje. Reguła nigdy nie uruchamia innej reguły, a zmiany z Jiry nie uruchamiają żadnej.',
  'New rule': 'Nowa reguła',
  'This project has no rules yet': 'Ten projekt nie ma jeszcze reguł',

  // a rule in the list
  'Rule “{name}”': 'Reguła „{name}”',
  'Edit the rule “{name}”': 'Edytuj regułę „{name}”',
  'Delete the rule “{name}”': 'Usuń regułę „{name}”',
  'Only if': 'Tylko gdy',
  Then: 'Wtedy',
  always: 'zawsze',
  'This rule switched itself off: {reason}.': 'Ta reguła sama się wyłączyła: {reason}.',
  'Its log says what went wrong.': 'W jej dzienniku widać, co się nie udało.',
  'Once you switch it on again, it acts with your permissions.': 'Gdy włączysz ją ponownie, będzie działać z Twoimi uprawnieniami.',
  'The rule is deleted with its log. What it changed stays as it is.': 'Reguła zniknie razem z dziennikiem. To, co zmieniła, zostanie.',

  // what sets a rule off
  'An issue is created': 'Powstaje zadanie',
  'The status changes': 'Zmienia się status',
  'The status changes to “{status}”': 'Status zmienia się na „{status}”',
  'A field changes': 'Zmienia się pole',
  'A field changes: {fields}': 'Zmienia się pole: {fields}',
  'A comment is added': 'Pojawia się komentarz',

  // the form
  'Edit rule': 'Edycja reguły',
  'The rule will act with your permissions.': 'Reguła będzie działać z Twoimi uprawnieniami.',
  'Bugs get high priority': 'Błędy dostają wysoki priorytet',
  'To the status': 'Na status',
  'Sprint and Fix version: the rule does not see the moves TeamHub makes itself, when a sprint is closed or deleted, a version is released with open issues, or subtasks follow their parent.':
    'Sprint i Wersja: reguła nie widzi zmian, które TeamHub robi sam, gdy sprint zostaje zamknięty lub usunięty, wersja wychodzi z otwartymi zadaniami albo podzadania idą za zadaniem nadrzędnym.',
  'Only if the issue meets this query': 'Tylko gdy zadanie spełnia to zapytanie',
  'Leave it empty for every issue.': 'Puste pole oznacza każde zadanie.',
  'Then change the issue': 'Wtedy zmień zadanie',
  'The reporter': 'Zgłaszający',
  'the reporter': 'zgłaszający',
  nobody: 'nikt',
  'Add a comment': 'Dodaj komentarz',
  'When many issues change at once, the rule acts on each of them: people may get a notification and an e-mail for every one.':
    'Gdy naraz zmieni się wiele zadań, reguła zadziała na każdym z nich: ludzie mogą dostać powiadomienie i e-mail o każdym.',

  // the log
  Log: 'Dziennik',
  'Log of the rule “{name}”': 'Dziennik reguły „{name}”',
  'The 100 newest runs of the last 30 days. An issue that does not meet the condition leaves no entry.':
    '100 najnowszych uruchomień z ostatnich 30 dni. Zadanie, które nie spełnia warunku, nie zostawia wpisu.',
  'The rule has not run yet.': 'Reguła jeszcze nie zadziałała.',
  'an issue no longer in this project': 'zadanie, którego nie ma już w tym projekcie',
  'Failed: {reason}': 'Nie udało się: {reason}',
};
