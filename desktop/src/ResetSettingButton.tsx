import { Icon } from "./Icon";

type ResetSettingButtonProps = {
  label: string;
  setting: string;
  atDefault: boolean;
  disabled?: boolean;
  showLabel?: boolean;
  onReset: () => void;
};

export function ResetSettingButton({ label, setting, atDefault, disabled, showLabel, onReset }: ResetSettingButtonProps) {
  const accessibleName = label + " · " + setting;
  return (
    <button type="button" className={showLabel ? "settings-reset-group icon-label" : "settings-reset"}
      title={accessibleName} aria-label={accessibleName}
      disabled={disabled || atDefault} onClick={onReset}>
      <Icon name="reset" />
      {showLabel && label}
    </button>
  );
}
