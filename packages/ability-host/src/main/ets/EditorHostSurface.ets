import { UIContext, window } from '@kit.ArkUI';
import {
  DefaultXComponent,
  MAIN_WINDOW_ID,
  WindowManager,
  dispatchWindowKeyPreIme,
  getNavigationPort,
  invokeNativeBackPressInterceptor
} from '@ohos-rs/ability';

export function handleEditorBackPress(
  uiContext: UIContext,
  moduleName: string,
  windowId: number = MAIN_WINDOW_ID
): boolean {
  try {
    const navPort = getNavigationPort(window.findWindow(uiContext.getWindowName()));
    if (navPort?.onBackPress?.(windowId) === true) {
      return true;
    }
  } catch {
    // Ignore missing navigation port when no ArkTS navigation bar is mounted.
  }
  return invokeNativeBackPressInterceptor(moduleName);
}

@Component
export struct EditorHostSurface {
  @Prop moduleName: string = '';
  @Prop splashIcon?: Resource = undefined;
  @Prop splashBackground: ResourceColor = '#111316';
  @Prop windowId: number = MAIN_WINDOW_ID;
  @StorageProp('bridgeSessionId') bridgeSessionId: string = '';

  build() {
    Stack({ alignContent: Alignment.Center }) {
      // Seamless full-bleed brand-color handoff backdrop behind DefaultXComponent while wgpu presents its first frame.
      Stack({ alignContent: Alignment.Center }) {
        if (this.splashIcon !== undefined) {
          Image(this.splashIcon)
            .width(300)
            .height(300)
            .objectFit(ImageFit.Contain)
        }
      }
      .width('100%')
      .height('100%')
      .backgroundColor(this.splashBackground)
      .hitTestBehavior(HitTestMode.None)

      if (this.moduleName !== '') {
        DefaultXComponent({
          moduleName: this.moduleName,
          windowId: this.windowId,
          sessionIdProp: this.bridgeSessionId
        })
          .width('100%')
          .height('100%')
      }
    }
    .width('100%')
    .height('100%')
    .expandSafeArea([SafeAreaType.SYSTEM], [SafeAreaEdge.TOP, SafeAreaEdge.BOTTOM])
    .backgroundColor(this.splashBackground)
    .onKeyPreIme((event: KeyEvent): boolean => {
      try {
        const win = window.findWindow(this.getUIContext().getWindowName());
        return dispatchWindowKeyPreIme(win, event, this.windowId);
      } catch {
        return false;
      }
    })
    .onTouch((event: TouchEvent) => {
      if (event.type === TouchType.Down) {
        try {
          let win: window.Window | undefined;
          try {
            win = window.findWindow(this.getUIContext().getWindowName());
          } catch {
            win = undefined;
          }
          WindowManager.getInstance().setUserInteractedWindow(this.windowId, win);
        } catch {
          // Best-effort focus notification when WindowManager is ready.
        }
      }
    })
  }
}
