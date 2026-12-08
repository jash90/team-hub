// What the picker's filter keeps, apart from the picker so that it can be tested without a page.

/** The text without accents and in lower case: "Łódź" is found by "lodz". */
export function fold(text: string): string {
  return text
    .normalize('NFD')
    .replace(/[̀-ͯ]/g, '')
    .replace(/ł/gi, 'l')
    .toLowerCase();
}

/** The options whose label or keywords hold what was typed; all of them while nothing is typed. */
export function matching<O extends { label: string; keywords?: string }>(options: O[], filter: string): O[] {
  const wanted = fold(filter);

  return wanted ? options.filter((option) => fold(`${option.label} ${option.keywords ?? ''}`).includes(wanted)) : options;
}
