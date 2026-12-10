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

export type SymbolName = keyof typeof symbols | "stop";

export function Icon({ name, filled = false }: { name: SymbolName; filled?: boolean }) {
  if (name === "stop") {
    return <svg className="material-symbol" width="1em" height="1em" viewBox="0 -960 960 960"
      fill="currentColor" aria-hidden="true" focusable="false">
      <path d="M240-320v-320q0-33 23.5-56.5T320-720h320q33 0 56.5 23.5T720-640v320q0 33-23.5 56.5T640-240H320q-33 0-56.5-23.5T240-320Zm80 0h320v-320H320v320Zm160-160Z" />
    </svg>;
  }
  return <span className="material-symbol" data-filled={filled || undefined}
    aria-hidden="true">{String.fromCodePoint(symbols[name])}</span>;
}
