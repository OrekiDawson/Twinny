const symbols = {
  archive: "archive",
  appearance: "palette",
  assistant: "smart_toy",
  newChat: "add_comment",
  newProject: "create_new_folder",
  openProject: "folder_open",
  providers: "dns",
  refresh: "refresh",
  reset: "restart_alt",
  retry: "replay",
  search: "search",
  send: "send",
  sidebar: "menu",
} as const;

export function Icon({ name }: { name: keyof typeof symbols }) {
  return <span className="material-symbol" aria-hidden="true">{symbols[name]}</span>;
}
