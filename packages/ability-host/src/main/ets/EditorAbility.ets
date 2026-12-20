import { AbilityConstant, ConfigurationConstant, Want } from '@kit.AbilityKit';
import { KeyboardAvoidMode, window } from '@kit.ArkUI';
import {
  LazyPlugin,
  NativeAbility,
  BridgePluginHookContext,
  BridgeLifecycleEvent,
  BridgeCallContext,
  BridgeTypedValue,
  expectBridgeRequestType
} from '@ohos-rs/ability';
import { WindowPlugin } from '@ohos-rs/ability-plugin-window';
import { ClipboardPlugin } from '@ohos-rs/ability-plugin-clipboard';
import { UrlPlugin } from '@ohos-rs/ability-plugin-url';
import { FilesPlugin } from '@ohos-rs/ability-plugin-files';
import { AppControlPlugin } from '@ohos-rs/ability-plugin-app-control';
import { PermissionPlugin } from '@ohos-rs/ability-plugin-permission';
import { MenuPlugin } from '@ohos-rs/ability-plugin-menu';
import { NotificationPlugin } from '@ohos-rs/ability-plugin-notification';
import { SystemStatePlugin } from '@ohos-rs/ability-plugin-system-state';
import { AccessibilityPlugin } from '@ohos-rs/ability-plugin-accessibility';
import { applyInitialColorMode, colorModeFromBridgeCode, rememberColorMode } from './EditorColorMode';
import {
  EDITOR_WINDOW_ICON_READY_KEY,
  applyPreparedWindowIcon,
  prepareInitialWindowIcon,
  releasePreparedWindowIcon
} from './EditorWindowIcon';
import { StartingWindowGate } from './EditorStartingWindow';

export interface EditorPluginOptions {
  /**
   * Set for editors whose initial Frame 1 renders a temporary splash while an async worker builds
   * the session, so the starting window stays up until the real workbench posts its first title.
   */
  waitForWorkbenchTitle?: boolean;
}

class EditorWindowPlugin extends WindowPlugin {
  private readonly waitForWorkbenchTitle: boolean;

  constructor(waitForWorkbenchTitle: boolean = false) {
    super();
    this.waitForWorkbenchTitle = waitForWorkbenchTitle;
  }

  override async onLifecycle(event: BridgeLifecycleEvent, context: BridgePluginHookContext): Promise<void> {
    await super.onLifecycle(event, context);
    if (event.kind === 'ui-context-ready') {
      context.getUIContext().setKeyboardAvoidMode(KeyboardAvoidMode.RESIZE);
    }
  }

  override async invokeAsync(
    action: string,
    payload: BridgeTypedValue,
    context: BridgeCallContext
  ): Promise<BridgeTypedValue> {
    try {
      return await super.invokeAsync(action, payload, context);
    } finally {
      // Run in `finally` so tablet devices (where `set-window-icon` throws unsupported) still
      // dismiss the starting window right after Frame 1 instead of waiting for the fallback timer.
      if ((action === 'set-window-icon' || action === 'set-title') && context.isActive()) {
        try {
          StartingWindowGate.onWindowAction(context.getWindowStage(), action, this.waitForWorkbenchTitle);
        } catch {
          // Ignore if WindowStage is unavailable during teardown.
        }
      }
    }
  }
}

interface SetColorModeRequest {
  colorMode: number;
}

/** Remembers the editor's color-mode requests so the next launch opens in that theme from frame 0. */
class EditorAppControlPlugin extends AppControlPlugin {
  override invokeSync(action: string, payload: BridgeTypedValue, context: BridgeCallContext): BridgeTypedValue {
    const response = super.invokeSync(action, payload, context);
    if (action === 'set-color-mode') {
      try {
        const request = expectBridgeRequestType(
          payload, 'ohos.app-control', action, 'ohos.app_control.SetColorModeRequest'
        ) as SetColorModeRequest;
        const mode = colorModeFromBridgeCode(request.colorMode);
        if (mode !== undefined) {
          rememberColorMode(context.abilityContext, mode);
        }
      } catch {
        // Remembering is best effort; the color mode itself was already applied.
      }
    }
    return response;
  }
}

export function editorPlugins(scheme: string, options?: EditorPluginOptions): LazyPlugin[] {
  const waitForWorkbenchTitle = options?.waitForWorkbenchTitle === true;
  return [
    // Keep ohos.menu registered for winit's extended-plugins contract, while disabling
    // ArkTS menu chrome and its priority-100 onKeyPreIme shortcut/ESC interceptor.
    new LazyPlugin(() => new MenuPlugin({ showMenuBar: false, handleKeyboardShortcuts: false })),
    new LazyPlugin(() => new NotificationPlugin({ scheme: scheme })),
    new LazyPlugin(() => new SystemStatePlugin()),
    new LazyPlugin(() => new AccessibilityPlugin()),
    new LazyPlugin(() => new PermissionPlugin()),
    new LazyPlugin(() => new EditorWindowPlugin(waitForWorkbenchTitle)),
    new LazyPlugin(() => new ClipboardPlugin()),
    new LazyPlugin(() => new UrlPlugin()),
    new LazyPlugin(() => new FilesPlugin(false)),
    new LazyPlugin(() => new EditorAppControlPlugin())
  ];
}

export class EditorAbility extends NativeAbility {
  public defaultPage: boolean = false;
  /**
   * Color mode for the very first launch, before the editor has ever requested one. Dark-default
   * editors set `COLOR_MODE_DARK` so the window and title bar never open light and flip dark.
   */
  public defaultColorMode: ConfigurationConstant.ColorMode = ConfigurationConstant.ColorMode.COLOR_MODE_NOT_SET;
  private windowIconGeneration: number = 0;
  private activeWindowStage?: window.WindowStage;

  override onCreate(want: Want, launchParam: AbilityConstant.LaunchParam): void {
    // Must run before NativeAbility starts accepting lifecycle events: setColorMode synchronously
    // fires onConfigurationUpdate, which is ignored until super.onCreate.
    applyInitialColorMode(this.context, this.defaultColorMode);
    super.onCreate(want, launchParam);
  }

  override onWindowStageDestroy(): void {
    this.windowIconGeneration += 1;
    StartingWindowGate.unregister(this.activeWindowStage);
    this.activeWindowStage = undefined;
    super.onWindowStageDestroy();
  }

  override onDestroy(): Promise<void> {
    StartingWindowGate.unregister(this.activeWindowStage);
    this.activeWindowStage = undefined;
    return super.onDestroy();
  }

  protected override async loadWindowStageContent(windowStage: window.WindowStage): Promise<void> {
    const generation = ++this.windowIconGeneration;
    StartingWindowGate.unregister(this.activeWindowStage);
    this.activeWindowStage = windowStage;
    StartingWindowGate.register(windowStage);
    AppStorage.setOrCreate<number>(EDITOR_WINDOW_ICON_READY_KEY, 0);
    // Start decoding `window_icon` immediately in parallel with `loadContent` so `setMissionWindowIcon`
    // can run right after the window exists, before `EditorHostSurface` mounts `DefaultXComponent`.
    const preparedIcon = prepareInitialWindowIcon(this.context);
    try {
      await windowStage.loadContent('pages/Index');
    } catch (error) {
      void releasePreparedWindowIcon(preparedIcon);
      StartingWindowGate.remove(windowStage, 'load-content-error');
      if (this.windowIconGeneration === generation) {
        AppStorage.setOrCreate<number>(EDITOR_WINDOW_ICON_READY_KEY, generation);
      }
      throw new Error(`Unable to load editor WindowStage content: ${String(error)}`);
    }
    try {
      await applyPreparedWindowIcon(this.context, preparedIcon);
    } finally {
      if (this.windowIconGeneration === generation) {
        AppStorage.setOrCreate<number>(EDITOR_WINDOW_ICON_READY_KEY, generation);
      }
    }
  }
}
