const symbols = {
  sidebarClose: 0xf717,
  sidebarOpen: 0xf716,
  assistant: 0xf06c,
  addProject: 0xe2cc,
  openProject: 0xe2c8,
  project: 0xe2c7,
  newChat: 0xf88d,
  search: 0xef7a,
  send: 0xe5d8,
  expand: 0xe5cf,
  archive: 0xe149,
  refresh: 0xe5d5,
  appearance: 0xe40a,
  providers: 0xe875,
  retry: 0xe429,
  reset: 0xf053,
} as const;

export type SymbolName = keyof typeof symbols;

export function Icon({ name, filled = false }: { name: SymbolName; filled?: boolean }) {
  return <span className="material-symbol" data-filled={filled || undefined}
    aria-hidden="true">{String.fromCodePoint(symbols[name])}</span>;
}
