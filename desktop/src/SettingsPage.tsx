import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Icon, type SymbolName } from "./Icon";
import { ProviderPresets } from "./ProviderPresets";
import { ResetSettingButton } from "./ResetSettingButton";
import { RetrySettings } from "./RetrySettings";
import { settingsTiming, settingsPaint } from "./settingsTiming";
import type { DesktopPlatform } from "./platformUx";
import type { LanguagePreference, ThemePreference, ThemeState } from "./theme";
import type messages from "./messages.json";
import { AboutSettings } from "./AboutSettings";
import { NativeSudoDiagnostics } from "./NativeSudoDiagnostics";
import { NetworkSettings } from "./NetworkSettings";
import { SettingsSelect } from "./SettingsSelect";
import { Windows会话沙箱 } from "./Windows会话沙箱";

type Labels = typeof messages["en-US"];
export const settingsPages = ["appearance", "projects", "models", "assistant", "devices", "advanced", "about"] as const;
export type SettingsPage = typeof settingsPages[number];
type 助理权限 = "fullAccess" | "workspaceWrite" | "readOnly";
type 权限快照 = { current: 助理权限; default: 助理权限 };

type 配置域条目 = { id: string; createdAt: number | null; sessions: number | null };
type 配置域列表 = { current: string; next: string; overridden: boolean; preferenceInvalid: boolean; profiles: 配置域条目[] };

function 数据目录设置({ labels }: { labels: Labels["dataLocations"] }) {
  const [路径, 设置路径] = useState<{ data: string; sessions: string; previous: string | null } | null>(null);
  const [失败, 设置失败] = useState(false);
  useEffect(() => {
    let 活动 = true;
    void invoke<{ data: string; sessions: string; previous: string | null }>("data_locations").then(
      结果 => { if (活动) 设置路径(结果); },
      () => { if (活动) 设置失败(true); },
    );
    return () => { 活动 = false; };
  }, []);
  async function 打开(kind: "data" | "sessions" | "previous") {
    设置失败(false);
    try { await invoke("open_data_location", { kind }); }
    catch { 设置失败(true); }
  }
  return <div aria-label={labels.title}>
    {(["data", "sessions"] as const).map(kind => <div key={kind} className="setting-row">
      <div>{labels[kind]}{路径 && <small className="settings-path" dir="auto">{路径[kind]}</small>}</div>
      <button type="button" className="quiet-button" aria-label={labels.open.replace("{name}", labels[kind])}
        disabled={!路径} onClick={() => void 打开(kind)}>{labels.openButton}</button>
    </div>)}
    {路径?.previous && <div className="setting-row">
      <div>{labels.previous}<small className="settings-path">{labels.previousHint}</small>
        <small className="settings-path" dir="auto">{路径.previous}</small></div>
      <button type="button" className="quiet-button" onClick={() => void 打开("previous")}>{labels.openButton}</button>
    </div>}
    {失败 && <p role="alert">{labels.failed}</p>}
  </div>;
}

function 会话导入设置({ labels }: { labels: Labels["sessionImport"] }) {
  const [列表, 设置列表] = useState<配置域列表 | null>(null);
  const [操作, 设置操作] = useState<"import" | "select" | null>(null);
  const [提示, 设置提示] = useState<string | null>(null);
  const [错误, 设置错误] = useState<string | null>(null);
  useEffect(() => {
    let 当前 = true;
    let 序号 = 0;
    function 更新列表(首次: boolean) {
      const 查询 = ++序号;
      void invoke<配置域列表>("native_profiles").then(
        值 => { if (当前 && 查询 === 序号) 设置列表(值); },
        () => { if (首次 && 当前 && 查询 === 序号) 设置错误(labels.profileLoadFailed); },
      );
    }
    const 监听 = listen("twinny:profiles-changed", () => { if (当前) 更新列表(false); });
    void 监听.then(() => { if (当前) 更新列表(true); }, () => { if (当前) 更新列表(true); });
    return () => {
      当前 = false;
      void 监听.then(取消 => 取消(), () => undefined);
    };
  }, [labels.profileLoadFailed]);

  async function 导入() {
    设置操作("import");
    设置提示(null);
    设置错误(null);
    try {
      const 导入项 = await invoke<配置域条目 | null>("import_native_sessions", { title: labels.choose });
      if (导入项) {
        设置列表(当前 => 当前 ? { ...当前, profiles: [
          ...当前.profiles.filter(项 => 项.id === "default"),
          导入项,
          ...当前.profiles.filter(项 => 项.id !== "default" && 项.id !== 导入项.id),
        ] } : 当前);
        设置提示(labels.complete.replace("{count}", String(导入项.sessions ?? 0)));
      }
    } catch (故障) {
      const 原因 = typeof 故障 === "string" ? 故障 : "";
      设置错误(原因 === "session_import_changed" ? labels.changed
        : 原因 === "session_import_missing" ? labels.missing
        : 原因 === "session_import_format" ? labels.unsupported : labels.failed);
    } finally {
      设置操作(null);
    }
  }

  async function 选择(id: string) {
    设置操作("select");
    设置错误(null);
    try {
      await invoke("select_native_profile", { id });
      设置列表(当前 => 当前 ? { ...当前, next: id, preferenceInvalid: false } : 当前);
      设置提示(id === 列表?.current ? null : labels.restart);
    } catch {
      设置错误(labels.saveFailed);
    } finally {
      设置操作(null);
    }
  }

  return <div className="settings-group" aria-label={labels.title}>
    <div className="setting-row">
      <div>
        <label htmlFor="import-native-sessions">{labels.title}</label>
        <small className="settings-path" id="session-import-hint">{labels.notice}</small>
      </div>
      <div className="setting-controls">
        <button id="import-native-sessions" type="button" className="quiet-button"
          aria-describedby="session-import-hint" disabled={操作 !== null || !列表}
          onClick={() => void 导入()}>{操作 === "import" ? labels.importing : labels.choose}</button>
      </div>
    </div>
    {列表 && <div className="setting-row">
      <div>
        <label htmlFor="native-profile">{labels.profile}</label>
        <small className="settings-path" id="native-profile-hint">{列表.overridden ? labels.fixed : labels.profileNotice}</small>
      </div>
      <div className="setting-controls">
        <SettingsSelect id="native-profile" label={labels.profile} description="native-profile-hint"
          disabled={操作 !== null || 列表.overridden} value={列表.next}
          onChange={value => void 选择(value)} options={列表.profiles.map(配置域 => ({
            value: 配置域.id,
            label: 配置域.createdAt !== null
              ? labels.importedProfile.replace("{date}", new Date(配置域.createdAt * 1000).toLocaleString())
              : 配置域.id === "default" ? labels.defaultProfile : 配置域.id,
          }))} />
      </div>
    </div>}
    {列表?.preferenceInvalid && <div className="setting-row">
      <small role="status">{labels.profileInvalid}</small>
      <button className="quiet-button" type="button" disabled={操作 !== null}
        onClick={() => void 选择("default")}>{labels.restoreDefault}</button>
    </div>}
    {提示 && <p role="status">{提示}</p>}
    {错误 && <p role="alert">{错误}</p>}
  </div>;
}

export function SettingsPage({ page, selectPage, close, appearance, unavailable, labels, platform, onSandboxReady }: {
  page: SettingsPage; selectPage: (page: SettingsPage) => void; close: () => void;
  appearance: ThemeState | null; unavailable: boolean; labels: Labels; platform: DesktopPlatform;
  onSandboxReady: () => void;
}) {
  const heading = useRef<HTMLHeadingElement>(null);
  const content = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    heading.current?.focus({ preventScroll: true });
    settingsPaint("settings-paint");
  }, []);
  useLayoutEffect(() => {
    if (content.current) content.current.scrollTop = 0;
    heading.current?.focus({ preventScroll: true });
  }, [page]);

  const [访问过, 记录访问] = useState(() => new Set<SettingsPage>([page]));
  useEffect(() => {
    记录访问(旧值 => 旧值.has(page) ? 旧值 : new Set([...旧值, page]));
  }, [page]);
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (appearance && page === "appearance" && !saving) settingsPaint("settings-editable");
  }, [appearance, page, saving]);

  const [个人助理权限, 设置助理权限] = useState<权限快照>();
  const [权限错误, 设置权限错误] = useState(false);
  useEffect(() => {
    if (page !== "assistant") return;
    let 当前 = true;
    invoke<权限快照>("assistant_permission", { permission: null }).then(
      权限 => { if (当前) 设置助理权限(权限); },
      () => { if (当前) 设置权限错误(true); },
    );
    return () => { 当前 = false; };
  }, [page]);

  async function 更新助理权限(permission: 助理权限) {
    setSaving(true);
    设置权限错误(false);
    try {
      设置助理权限(await invoke<权限快照>("assistant_permission", { permission }));
    } catch {
      设置权限错误(true);
    } finally {
      setSaving(false);
    }
  }
  const pages: { id: SettingsPage; label: string; icon: SymbolName }[] = [
    { id: "appearance", label: labels.appearance.title, icon: "appearance" },
    { id: "projects", label: labels.projectStorage.group, icon: "project" },
    { id: "models", label: labels.settingsPages.models, icon: "providers" },
    { id: "assistant", label: labels.personalAssistant, icon: "assistant" },
    { id: "devices", label: labels.lanFirewall.title, icon: "设备" },
    { id: "advanced", label: labels.settingsPages.advanced, icon: "retry" },
    { id: "about", label: labels.nativeMenu.about, icon: "info" },
  ];

  async function updateSettings(command: string, value: Record<string, string | null>) {
    setSaving(true);
    setFailed(false);
    try {
      await invoke(command, value);
    } catch {
      setFailed(true);
    } finally {
      setSaving(false);
    }
  }

  const setTheme = (preference: ThemePreference) => updateSettings("set_theme_preference", { preference });
  const setLanguage = (language: LanguagePreference) =>
    updateSettings("set_language_preference", { language });
  const setProjectRoot = (choose: boolean) =>
    updateSettings("set_project_root", { title: choose ? labels.projectStorage.choose : null });

  return <div className="settings-route">
    <nav className="settings-navigation" aria-label={labels.settings}>
      <button type="button" className="navigation-item icon-label settings-back" onClick={close}>
        <Icon name="back" /><span className="button-label">{labels.returnToWorkbench}</span>
      </button>
      {pages.map(item => <button key={item.id} className="navigation-item icon-label"
        aria-current={page === item.id ? "page" : undefined} aria-controls={item.id}
        onClick={() => { if (page !== item.id) { settingsTiming("category-click"); selectPage(item.id); settingsPaint("category-paint"); } }}><Icon name={item.icon} filled={page === item.id} />
        <span className="button-label">{item.label}</span></button>)}
    </nav>
    <main className="settings-content" ref={content}>
      <h1 ref={heading} tabIndex={-1} className="settings-title">{pages.find(item => item.id === page)?.label}</h1>
      <section id="appearance" aria-label={labels.appearance.title} hidden={page !== "appearance"}>
        {!appearance && !unavailable && <p role="status">{labels.loadingLocalSettings}</p>}
        {appearance && <div className="setting-row">
          <label htmlFor="appearance-theme">{labels.appearance.theme}</label>
          <div className="setting-controls">
            <SettingsSelect id="appearance-theme" label={labels.appearance.theme} disabled={saving} value={appearance.preference}
              onChange={value => void setTheme(value as ThemePreference)} options={[
                { value: "system", label: labels.appearance.system },
                { value: "light", label: labels.appearance.light },
                { value: "dark", label: labels.appearance.dark },
              ]} />
            <ResetSettingButton label={labels.appearance.reset} setting={labels.appearance.theme}
              atDefault={appearance.preference === appearance.defaultPreference} disabled={saving}
              onReset={() => void setTheme(appearance.defaultPreference)} />
          </div>
        </div>}
        {appearance && <div className="setting-row">
          <label htmlFor="appearance-language">{labels.appearance.language}</label>
          <div className="setting-controls">
            <SettingsSelect id="appearance-language" label={labels.appearance.language} disabled={saving} value={appearance.language}
              onChange={value => void setLanguage(value as LanguagePreference)} options={[
                { value: "system", label: labels.appearance.system },
                { value: "zh-CN", label: labels.appearance.chinese },
                { value: "en-US", label: labels.appearance.english },
              ]} />
            <ResetSettingButton label={labels.appearance.reset} setting={labels.appearance.language}
              atDefault={appearance.language === appearance.defaultLanguage} disabled={saving}
              onReset={() => void setLanguage(appearance.defaultLanguage)} />
          </div>
        </div>}
        {(failed || unavailable) && <p role="alert">{labels.appearance.unavailable}</p>}
      </section>
      <section id="models" aria-label={labels.settingsPages.models} hidden={page !== "models"}>
        {page === "models" && <ProviderPresets labels={labels.providers} retryLabels={labels.retry} />}
      </section>
      <section id="assistant" aria-label={labels.personalAssistant} hidden={page !== "assistant"}>
        {个人助理权限 && <div className="setting-row">
          <div>
            <label htmlFor="assistant-permission">{labels.assistantPermission.title}</label>
            <small className="settings-path" id="assistant-permission-hint">{labels.assistantPermission.notice}</small>
          </div>
          <div className="setting-controls">
            <SettingsSelect id="assistant-permission" label={labels.assistantPermission.title}
              description="assistant-permission-hint" disabled={saving} value={个人助理权限.current}
              onChange={value => void 更新助理权限(value as 助理权限)} options={[
                { value: "fullAccess", label: labels.assistantPermission.fullAccess },
                { value: "workspaceWrite", label: labels.assistantPermission.workspaceWrite },
                { value: "readOnly", label: labels.assistantPermission.readOnly },
              ]} />
            <ResetSettingButton label={labels.appearance.reset} setting={labels.assistantPermission.title}
              atDefault={个人助理权限.current === 个人助理权限.default} disabled={saving}
              onReset={() => void 更新助理权限(个人助理权限.default)} />
          </div>
        </div>}
        {!个人助理权限 && !权限错误 && <p role="status">{labels.assistantPermission.loading}</p>}
        {权限错误 && <p role="alert">{labels.assistantPermission.unavailable}</p>}
      </section>
      <section id="projects" aria-label={labels.projectStorage.group} hidden={page !== "projects"}>
        <div className="setting-row">
          <div>
            <label htmlFor="new-chat-permission">{labels.sessionPermission.defaultTitle}</label>
            <small id="new-chat-permission-description" className="settings-path">{labels.sessionPermission.defaultNotice}</small>
          </div>
          <div className="setting-controls">
            <SettingsSelect id="new-chat-permission" label={labels.sessionPermission.defaultTitle}
              description="new-chat-permission-description" disabled={!appearance || saving}
              value={appearance?.newChatPermission ?? ""}
              options={[
                { value: "workspaceWrite", label: labels.sessionPermission.workspaceWrite },
                { value: "readOnly", label: labels.sessionPermission.readOnly },
                { value: "fullAccess", label: labels.sessionPermission.fullAccess },
              ]}
              onChange={value => void updateSettings("set_new_chat_permission", { permission: value })} />
            <ResetSettingButton label={labels.appearance.reset} setting={labels.sessionPermission.defaultTitle}
              atDefault={appearance?.newChatPermission === appearance?.defaultNewChatPermission} disabled={!appearance || saving}
              onReset={() => appearance && void updateSettings("set_new_chat_permission", { permission: appearance.defaultNewChatPermission })} />
          </div>
        </div>
        <div className="setting-row">
          <div>
            {labels.projectStorage.root}
            <small className="settings-path">{appearance?.projectRoot ?? (appearance || unavailable
              ? labels.projectStorage.unavailable : labels.loadingLocalSettings)}</small>
          </div>
          <div className="setting-controls">
            <button disabled={!appearance || saving} onClick={() => void setProjectRoot(true)}>{labels.projectStorage.choose}</button>
            <ResetSettingButton label={labels.appearance.reset} setting={labels.projectStorage.root}
              atDefault={appearance?.projectRootIsDefault ?? false} disabled={!appearance || saving} onReset={() => void setProjectRoot(false)} />
          </div>
        </div>
        {failed && <p role="alert">{labels.projectStorage.saveFailed}</p>}
        {page === "projects" && platform === "windows" &&
          <Windows会话沙箱 labels={labels.sessionSandboxSetup} onReady={onSandboxReady} />}
        {(page === "projects" || 访问过.has("projects")) && <数据目录设置 labels={labels.dataLocations} />}
        {(page === "projects" || 访问过.has("projects")) && <会话导入设置 labels={labels.sessionImport} />}
      </section>
      <section id="devices" aria-label={labels.lanFirewall.title} hidden={page !== "devices"}>
        {page === "devices" && <NetworkSettings labels={labels.lanFirewall} />}
      </section>
      <section id="advanced" aria-label={labels.settingsPages.advanced} hidden={page !== "advanced"}>
        <p className="settings-intro">{labels.retry.description}</p>
        {(page === "advanced" || 访问过.has("advanced")) && <RetrySettings labels={labels.retry} />}
      </section>
      <section id="about" aria-label={labels.nativeMenu.about} hidden={page !== "about"}>
        {page === "about" && <>
          <AboutSettings labels={labels.about} />
          {platform === "windows" && <NativeSudoDiagnostics labels={labels.nativeSudo} />}
        </>}
      </section>
    </main>
  </div>;
}
