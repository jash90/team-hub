//! The sample pages a template puts in the project's own space of the knowledge base, when the
//! wiki is on for the project. A `[[link]]` in a body names the title of another page of the
//! same template, in the same language.

use super::TemplatePage;
use crate::demo::DemoText as Text;

const DEFINITION_OF_DONE: Text = Text::new("Definition of done", "Definicja ukończenia");

pub(super) const WEB_PAGES: &[TemplatePage] = &[
    TemplatePage {
        title: Text::new("About this space", "O tej przestrzeni"),
        parent: None,
        body: Text::new(
            "This space keeps the project's documentation: how the team works, when an issue is done and how a release goes out.\n\nThe pages here are examples. Change them to fit the team, or remove them together with the sample issues with **Remove examples** at the top of the project.\n\n- [[Definition of done]]\n- [[Release checklist]]\n",
            "Ta przestrzeń przechowuje dokumentację projektu: jak pracuje zespół, kiedy zgłoszenie jest ukończone i jak wychodzi wydanie.\n\nStrony w niej to przykłady. Dopasuj je do zespołu albo usuń razem z przykładowymi zgłoszeniami przyciskiem **Usuń przykłady** u góry projektu.\n\n- [[Definicja ukończenia]]\n- [[Lista kontrolna wydania]]\n",
        ),
    },
    TemplatePage {
        title: DEFINITION_OF_DONE,
        parent: Some(0),
        body: Text::new(
            "An issue is done when:\n\n- [ ] the code is reviewed and merged into the main branch\n- [ ] the acceptance criteria of the story are met\n- [ ] automated tests cover the change and pass\n- [ ] the change works on the test environment\n- [ ] documentation is updated where the change needs it\n",
            "Zgłoszenie jest ukończone, gdy:\n\n- [ ] kod przeszedł przegląd i jest scalony z gałęzią główną\n- [ ] kryteria akceptacji historyjki są spełnione\n- [ ] zmianę pokrywają testy automatyczne i przechodzą\n- [ ] zmiana działa na środowisku testowym\n- [ ] dokumentacja jest uzupełniona tam, gdzie zmiana tego wymaga\n",
        ),
    },
    TemplatePage {
        title: Text::new("Release checklist", "Lista kontrolna wydania"),
        parent: None,
        body: Text::new(
            "Before a release:\n\n1. Every issue of the release is done (see [[Definition of done]]).\n2. The release notes are written from the issues of the release.\n3. The database changes are backward compatible.\n4. Somebody other than the author checks the main paths on the test environment.\n\nAfter the release, watch the errors and response times for a quarter of an hour, then mark the release as released.\n",
            "Przed wydaniem:\n\n1. Każde zgłoszenie wydania jest ukończone (zob. [[Definicja ukończenia]]).\n2. Informacje o wydaniu są spisane ze zgłoszeń wydania.\n3. Zmiany w bazie danych są zgodne wstecz.\n4. Ktoś inny niż autor sprawdza główne ścieżki na środowisku testowym.\n\nPo wydaniu obserwuj błędy i czasy odpowiedzi przez kwadrans, a potem oznacz wydanie jako wydane.\n",
        ),
    },
];

pub(super) const MOBILE_PAGES: &[TemplatePage] = &[
    TemplatePage {
        title: Text::new("About this space", "O tej przestrzeni"),
        parent: None,
        body: Text::new(
            "This space keeps the app's documentation: when an issue is done and how a version reaches the stores.\n\nThe pages here are examples. Change them to fit the team, or remove them together with the sample issues with **Remove examples** at the top of the project.\n\n- [[Definition of done]]\n- [[Store release]]\n",
            "Ta przestrzeń przechowuje dokumentację aplikacji: kiedy zgłoszenie jest ukończone i jak wersja trafia do sklepów.\n\nStrony w niej to przykłady. Dopasuj je do zespołu albo usuń razem z przykładowymi zgłoszeniami przyciskiem **Usuń przykłady** u góry projektu.\n\n- [[Definicja ukończenia]]\n- [[Publikacja w sklepach]]\n",
        ),
    },
    TemplatePage {
        title: DEFINITION_OF_DONE,
        parent: None,
        body: Text::new(
            "An issue is done when:\n\n- [ ] the code is reviewed and merged\n- [ ] it works on the oldest supported version of iOS and of Android\n- [ ] it was tested on a phone, not only in a simulator\n- [ ] texts are in every language of the app\n- [ ] crash reporting shows nothing new on the test build\n",
            "Zgłoszenie jest ukończone, gdy:\n\n- [ ] kod przeszedł przegląd i jest scalony\n- [ ] działa na najstarszej wspieranej wersji iOS i Androida\n- [ ] zostało sprawdzone na telefonie, nie tylko w symulatorze\n- [ ] teksty są we wszystkich językach aplikacji\n- [ ] raporty awarii nie pokazują niczego nowego w wersji testowej\n",
        ),
    },
    TemplatePage {
        title: Text::new("Store release", "Publikacja w sklepach"),
        parent: Some(0),
        body: Text::new(
            "1. Raise the version number and the build number.\n2. Send the build to the testers (TestFlight, internal testing on Google Play).\n3. Update the screenshots and the description of what is new.\n4. Submit the version for review in both stores.\n5. Release it to a part of the users first, and to everybody once the crash rate stays low.\n\nEvery issue of the version meets the [[Definition of done]].\n",
            "1. Podnieś numer wersji i numer kompilacji.\n2. Wyślij kompilację testerom (TestFlight, testy wewnętrzne w Google Play).\n3. Zaktualizuj zrzuty ekranu i opis nowości.\n4. Zgłoś wersję do weryfikacji w obu sklepach.\n5. Udostępnij ją najpierw części użytkowników, a wszystkim, gdy odsetek awarii pozostaje niski.\n\nKażde zgłoszenie wersji spełnia [[Definicja ukończenia]].\n",
        ),
    },
];

pub(super) const SUPPORT_PAGES: &[TemplatePage] = &[
    TemplatePage {
        title: Text::new("About this space", "O tej przestrzeni"),
        parent: None,
        body: Text::new(
            "This space keeps how the team handles requests: how quickly it answers and how a new request is sorted.\n\nThe pages here are examples. Change them to fit the team, or remove them together with the sample issues with **Remove examples** at the top of the project.\n\n- [[Response times]]\n- [[Triage rules]]\n",
            "Ta przestrzeń opisuje, jak zespół obsługuje zgłoszenia: jak szybko odpowiada i jak porządkuje nowe zgłoszenie.\n\nStrony w niej to przykłady. Dopasuj je do zespołu albo usuń razem z przykładowymi zgłoszeniami przyciskiem **Usuń przykłady** u góry projektu.\n\n- [[Czasy reakcji]]\n- [[Zasady przyjmowania zgłoszeń]]\n",
        ),
    },
    TemplatePage {
        title: Text::new("Response times", "Czasy reakcji"),
        parent: None,
        body: Text::new(
            "| Priority | First answer | Fix or workaround |\n|---|---|---|\n| Highest | 1 hour | 1 working day |\n| High | 4 hours | 3 working days |\n| Medium | 1 working day | in the next release |\n| Low | 3 working days | when there is time |\n\nThe clock runs in working hours only.\n",
            "| Priorytet | Pierwsza odpowiedź | Naprawa lub obejście |\n|---|---|---|\n| Najwyższy | 1 godzina | 1 dzień roboczy |\n| Wysoki | 4 godziny | 3 dni robocze |\n| Średni | 1 dzień roboczy | w najbliższym wydaniu |\n| Niski | 3 dni robocze | gdy będzie czas |\n\nCzas liczymy tylko w godzinach pracy.\n",
        ),
    },
    TemplatePage {
        title: Text::new("Triage rules", "Zasady przyjmowania zgłoszeń"),
        parent: Some(0),
        body: Text::new(
            "Whoever is on duty looks at new requests twice a day:\n\n1. Is it ours? If not, pass it on and say to whom.\n2. Can it be reproduced? If not, ask for the steps, the time and a screenshot.\n3. Set the priority from the impact on users, using [[Response times]].\n4. A request that needs a change in the product becomes a bug or a task on the board.\n",
            "Osoba na dyżurze przegląda nowe zgłoszenia dwa razy dziennie:\n\n1. Czy to nasze? Jeśli nie, przekaż dalej i napisz komu.\n2. Czy da się to odtworzyć? Jeśli nie, poproś o kroki, godzinę i zrzut ekranu.\n3. Ustaw priorytet według wpływu na użytkowników, korzystając z [[Czasy reakcji]].\n4. Zgłoszenie, które wymaga zmiany w produkcie, staje się błędem albo zadaniem na tablicy.\n",
        ),
    },
];

pub(super) const MARKETING_PAGES: &[TemplatePage] = &[
    TemplatePage {
        title: Text::new("About this space", "O tej przestrzeni"),
        parent: None,
        body: Text::new(
            "This space keeps what every campaign starts from: the rules of the brand and the brief.\n\nThe pages here are examples. Change them to fit the team, or remove them together with the sample issues with **Remove examples** at the top of the project.\n\n- [[Brand guidelines]]\n- [[Campaign brief]]\n",
            "Ta przestrzeń przechowuje to, od czego zaczyna się każda kampania: zasady marki i brief.\n\nStrony w niej to przykłady. Dopasuj je do zespołu albo usuń razem z przykładowymi zgłoszeniami przyciskiem **Usuń przykłady** u góry projektu.\n\n- [[Zasady marki]]\n- [[Brief kampanii]]\n",
        ),
    },
    TemplatePage {
        title: Text::new("Brand guidelines", "Zasady marki"),
        parent: None,
        body: Text::new(
            "## Voice\n\nWe write the way we speak to a customer: plainly, briefly and without jargon.\n\n## Look\n\n- The logo always has a margin of at least its own height.\n- Two colours lead, the others only accent.\n- Photos show real people at work rather than stock poses.\n\nEvery piece of content is checked against these rules before it goes for approval.\n",
            "## Ton\n\nPiszemy tak, jak mówimy do klienta: prosto, krótko i bez żargonu.\n\n## Wygląd\n\n- Logo zawsze ma margines co najmniej swojej wysokości.\n- Prowadzą dwa kolory, pozostałe tylko akcentują.\n- Zdjęcia pokazują prawdziwych ludzi przy pracy, a nie pozy ze stocku.\n\nKażdą treść sprawdzamy z tymi zasadami, zanim trafi do akceptacji.\n",
        ),
    },
    TemplatePage {
        title: Text::new("Campaign brief", "Brief kampanii"),
        parent: Some(0),
        body: Text::new(
            "Copy this page for a new campaign and fill it in before the first content is written.\n\n- **Goal:** what should change, and how we will measure it\n- **Audience:** who we speak to\n- **Message:** one sentence the audience should remember\n- **Channels:** where the campaign appears\n- **Budget and dates:**\n- **Approves:** who says yes to the content\n\nThe content follows the [[Brand guidelines]].\n",
            "Skopiuj tę stronę dla nowej kampanii i wypełnij ją, zanim powstanie pierwsza treść.\n\n- **Cel:** co ma się zmienić i jak to zmierzymy\n- **Odbiorcy:** do kogo mówimy\n- **Przekaz:** jedno zdanie, które odbiorcy mają zapamiętać\n- **Kanały:** gdzie kampania się pojawi\n- **Budżet i terminy:**\n- **Akceptuje:** kto zatwierdza treści\n\nTreści są zgodne z [[Zasady marki]].\n",
        ),
    },
];
