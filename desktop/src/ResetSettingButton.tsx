import { Icon } from "./Icon";

type ResetSettingButtonProps = {
  label: string;
  setting: string;
  atDefault: boolean;
  disabled?: boolean;
  onReset: () => void;
};

export function ResetSettingButton({ label, setting, atDefault, disabled, onReset }: ResetSettingButtonProps) {
  return (
    <button type="button" className="settings-reset icon-label" aria-label={label + " · " + setting}
      disabled={disabled || atDefault} onClick={onReset}>
      <Icon name="reset" />{label}
    </button>
  );
}
