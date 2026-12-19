import { common, ConfigurationConstant } from '@kit.AbilityKit';
import { preferences } from '@kit.ArkData';
import { hilog } from '@kit.PerformanceAnalysisKit';

const DOMAIN: number = 0x0000;
const TAG: string = 'EditorColorMode';
const PREFERENCES_NAME: string = 'zaoyu_ability_host';
const COLOR_MODE_KEY: string = 'app_color_mode';

function isColorMode(value: number): boolean {
  return value === ConfigurationConstant.ColorMode.COLOR_MODE_DARK ||
    value === ConfigurationConstant.ColorMode.COLOR_MODE_LIGHT ||
    value === ConfigurationConstant.ColorMode.COLOR_MODE_NOT_SET;
}

/** Maps an `ohos.app-control` `set-color-mode` code (0 Dark, 1 Light, 2 NoSet) to a ColorMode. */
export function colorModeFromBridgeCode(code: number): ConfigurationConstant.ColorMode | undefined {
  switch (code) {
    case 0:
      return ConfigurationConstant.ColorMode.COLOR_MODE_DARK;
    case 1:
      return ConfigurationConstant.ColorMode.COLOR_MODE_LIGHT;
    case 2:
      return ConfigurationConstant.ColorMode.COLOR_MODE_NOT_SET;
    default:
      return undefined;
  }
}

/** The app color mode the editor last requested through `ohos.app-control`, if any. */
export function loadRememberedColorMode(context: common.Context): ConfigurationConstant.ColorMode | undefined {
  try {
    const store = preferences.getPreferencesSync(context, { name: PREFERENCES_NAME });
    const value = store.getSync(COLOR_MODE_KEY, Number.NaN) as number;
    return typeof value === 'number' && isColorMode(value) ? value as ConfigurationConstant.ColorMode : undefined;
  } catch (error) {
    hilog.warn(DOMAIN, TAG, 'load color mode failed: %{public}s', String(error));
    return undefined;
  }
}

/** Remember the app color mode the editor requested so the next launch opens in it from frame 0. */
export function rememberColorMode(context: common.Context, mode: ConfigurationConstant.ColorMode): void {
  try {
    const store = preferences.getPreferencesSync(context, { name: PREFERENCES_NAME });
    if (store.getSync(COLOR_MODE_KEY, Number.NaN) === mode) {
      return;
    }
    store.putSync(COLOR_MODE_KEY, mode);
    store.flush().catch((error: Error): void => {
      hilog.warn(DOMAIN, TAG, 'flush color mode failed: %{public}s', String(error));
    });
  } catch (error) {
    hilog.warn(DOMAIN, TAG, 'remember color mode failed: %{public}s', String(error));
  }
}

/**
 * Apply the initial app color mode synchronously (call from `onCreate`, before the main window and
 * its title bar exist) so the window opens in the editor's theme instead of flipping after frame 1.
 * The editor's own last request wins; `defaultMode` covers the very first launch.
 */
export function applyInitialColorMode(
  context: common.UIAbilityContext,
  defaultMode: ConfigurationConstant.ColorMode
): void {
  const mode = loadRememberedColorMode(context) ?? defaultMode;
  if (mode === ConfigurationConstant.ColorMode.COLOR_MODE_NOT_SET) {
    return; // Follow the system; nothing to override.
  }
  try {
    context.getApplicationContext().setColorMode(mode);
  } catch (error) {
    hilog.warn(DOMAIN, TAG, 'initial setColorMode(%{public}d) failed: %{public}s', mode, String(error));
  }
}
