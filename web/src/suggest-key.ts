export function suggestKey(name: string, kind: 'project' | 'space'): string {
  const words = name
    .normalize('NFD')
    .replace(/[̀-ͯ]/g, '')
    .replace(/ł/gi, 'l')
    .toUpperCase()
    .split(/[^A-Z0-9]+/)
    .filter(Boolean);

  if (words.length === 0) {
    return '';
  }

  return (words.length === 1 ? words[0].slice(0, kind === 'project' ? 4 : 5) : words.map((word) => word[0]).join('')).replace(/^[0-9]+/, '').slice(0, kind === 'project' ? 6 : 8);
}
