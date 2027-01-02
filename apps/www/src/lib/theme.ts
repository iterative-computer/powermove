/** The site is light; these pages are designed dark. */
const DARK = ['/quanta'];

export const themeOf = (path: string): 'light' | 'dark' => (DARK.includes(path.replace(/(.)\/+$/, '$1')) ? 'dark' : 'light');
export const PAPER = { light: '#fffdf9', dark: '#000000' };
