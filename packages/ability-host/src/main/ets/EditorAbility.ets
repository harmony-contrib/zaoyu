import { KeyboardAvoidMode, window } from '@kit.ArkUI';
import { LazyPlugin, NativeAbility, BridgePluginHookContext, BridgeLifecycleEvent } from '@ohos-rs/ability';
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

class EditorWindowPlugin extends WindowPlugin {
  override async onLifecycle(event: BridgeLifecycleEvent, context: BridgePluginHookContext): Promise<void> {
    await super.onLifecycle(event, context);
    if (event.kind === 'ui-context-ready') {
      context.getUIContext().setKeyboardAvoidMode(KeyboardAvoidMode.RESIZE);
    }
  }
}

export function editorPlugins(scheme: string): LazyPlugin[] {
  return [
    // Keep ohos.menu registered for winit's extended-plugins contract, while disabling
    // ArkTS menu chrome and its priority-100 onKeyPreIme shortcut/ESC interceptor.
    new LazyPlugin(() => new MenuPlugin({ showMenuBar: false, handleKeyboardShortcuts: false })),
    new LazyPlugin(() => new NotificationPlugin({ scheme: scheme })),
    new LazyPlugin(() => new SystemStatePlugin()),
    new LazyPlugin(() => new AccessibilityPlugin()),
    new LazyPlugin(() => new PermissionPlugin()),
    new LazyPlugin(() => new EditorWindowPlugin()),
    new LazyPlugin(() => new ClipboardPlugin()),
    new LazyPlugin(() => new UrlPlugin()),
    new LazyPlugin(() => new FilesPlugin(false)),
    new LazyPlugin(() => new AppControlPlugin())
  ];
}

export class EditorAbility extends NativeAbility {
  public defaultPage: boolean = false;

  protected override async loadWindowStageContent(windowStage: window.WindowStage): Promise<void> {
    try {
      await windowStage.loadContent('pages/Index');
    } catch (error) {
      throw new Error(`Unable to load editor WindowStage content: ${String(error)}`);
    }
  }
}
