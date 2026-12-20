import { FrameCallback, UIContext, window } from '@kit.ArkUI';
import {
  DefaultXComponent,
  MAIN_WINDOW_ID,
  WindowManager,
  dispatchWindowKeyPreIme,
  getNavigationPort,
  invokeNativeBackPressInterceptor
} from '@ohos-rs/ability';
import { EDITOR_WINDOW_ICON_READY_KEY } from './EditorWindowIcon';

// HarmonyOS `startWindowIllustration` layout constants. Keep in sync with
// crates/zaoyu-ohos-common/src/splash.rs (`start_window_motif`).
const ILLUSTRATION_TOP_MARGIN_VP: number = 36;
const ILLUSTRATION_ZONE_FRACTION: number = 0.70;
const ILLUSTRATION_SCALE: number = 0.80;

// Defer mounting `DefaultXComponent` briefly until ArkUI commits its pure-ArkTS launch splash
// and `AceAppBar` finishes `SetAppIcon` + `AddButtonPointLightAnim`, preventing Rust
// `OnSurfaceCreated` / Frame 1-2 from blocking the titlebar icon.
const ICON_READY_TIMEOUT_MS: number = 120;
const SURFACE_MOUNT_SETTLE_FRAMES: number = 2;
const SURFACE_MOUNT_MIN_DELAY_MS: number = 32;
const SURFACE_MOUNT_FALLBACK_MS: number = 80;

class SurfaceMountFrameCallback extends FrameCallback {
  private readonly onNextFrame: () => void;

  constructor(onNextFrame: () => void) {
    super();
    this.onNextFrame = onNextFrame;
  }

  override onFrame(_frameTimeInNano: number): void {
    this.onNextFrame();
  }
}

export interface StartWindowMotifLayout {
  centerX: number;
  centerY: number;
  side: number;
}

/**
 * Places the launch motif exactly where HarmonyOS drew `startWindowIllustration`: centered in the
 * upper illustration zone `[36vp, 0.70 * windowHeight]` of the FULL window, sized
 * `min(windowHeight / 2, windowWidth) * 0.80` (never upscaled past the asset), then shifted into
 * content-area coordinates by subtracting the title-bar/decor height. All lengths are in vp.
 */
export function startWindowMotifLayout(
  windowWidthVp: number,
  windowHeightVp: number,
  decorHeightVp: number,
  assetSideVp: number
): StartWindowMotifLayout {
  const width = Math.max(0, windowWidthVp);
  const height = Math.max(0, windowHeightVp);
  const decor = Math.min(Math.max(0, decorHeightVp), height);
  const zoneBottom = Math.max(height * ILLUSTRATION_ZONE_FRACTION, ILLUSTRATION_TOP_MARGIN_VP);
  let side = Math.min(height / 2, width) * ILLUSTRATION_SCALE;
  if (assetSideVp > 0) {
    side = Math.min(side, assetSideVp);
  }
  return {
    centerX: width / 2,
    centerY: (ILLUSTRATION_TOP_MARGIN_VP + zoneBottom) / 2 - decor,
    side: Math.max(0, side)
  };
}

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
  /** Native pixel size of `splashIcon` (HarmonyOS never upscales the launch illustration). */
  @Prop splashIconPx: number = 640;
  @StorageProp('bridgeSessionId') bridgeSessionId: string = '';
  @StorageProp(EDITOR_WINDOW_ICON_READY_KEY) @Watch('onWindowIconReadyChange') windowIconReady: number = 0;
  @State private motifCenterX: number = 0;
  @State private motifCenterY: number = 0;
  @State private motifSide: number = 0;
  @State private surfaceMounted: boolean = false;
  private hostActive: boolean = false;
  private surfaceMountScheduled: boolean = false;
  private iconWaitTimer?: number;
  private surfaceMountTimer?: number;
  private surfaceFallbackTimer?: number;

  aboutToAppear(): void {
    this.hostActive = true;
    this.updateMotifLayout(0, 0);
    if (this.windowId !== MAIN_WINDOW_ID) {
      this.surfaceMounted = true;
      return;
    }
    if (this.windowIconReady > 0) {
      this.scheduleSurfaceMount();
      return;
    }
    this.iconWaitTimer = setTimeout((): void => {
      this.iconWaitTimer = undefined;
      this.scheduleSurfaceMount();
    }, ICON_READY_TIMEOUT_MS);
  }

  aboutToDisappear(): void {
    this.hostActive = false;
    this.clearMountTimers();
  }

  private clearMountTimers(): void {
    if (this.iconWaitTimer !== undefined) {
      clearTimeout(this.iconWaitTimer);
      this.iconWaitTimer = undefined;
    }
    if (this.surfaceMountTimer !== undefined) {
      clearTimeout(this.surfaceMountTimer);
      this.surfaceMountTimer = undefined;
    }
    if (this.surfaceFallbackTimer !== undefined) {
      clearTimeout(this.surfaceFallbackTimer);
      this.surfaceFallbackTimer = undefined;
    }
  }

  private onWindowIconReadyChange(): void {
    if (this.windowIconReady > 0) {
      this.scheduleSurfaceMount();
    }
  }

  private scheduleSurfaceMount(): void {
    if (!this.hostActive || this.surfaceMounted || this.surfaceMountScheduled) {
      return;
    }
    this.surfaceMountScheduled = true;
    if (this.iconWaitTimer !== undefined) {
      clearTimeout(this.iconWaitTimer);
      this.iconWaitTimer = undefined;
    }
    const scheduledAt = Date.now();
    // Fallback guarantees DefaultXComponent mounts even if VSync is paused or postFrameCallback fails.
    this.surfaceFallbackTimer = setTimeout((): void => {
      this.surfaceFallbackTimer = undefined;
      this.mountSurfaceNow();
    }, SURFACE_MOUNT_FALLBACK_MS);

    this.waitForArkUiFrames(SURFACE_MOUNT_SETTLE_FRAMES, scheduledAt);
  }

  private waitForArkUiFrames(remainingFrames: number, scheduledAt: number): void {
    if (!this.hostActive || this.surfaceMounted) {
      return;
    }
    if (remainingFrames <= 0) {
      const elapsed = Date.now() - scheduledAt;
      const remainingDelay = Math.max(0, SURFACE_MOUNT_MIN_DELAY_MS - elapsed);
      // Always yield out of the current onFrame tick via setTimeout so ArkUI finishes flushing
      // the splash + AppBar commit before DefaultXComponent triggers OnSurfaceCreated.
      this.surfaceMountTimer = setTimeout((): void => {
        this.surfaceMountTimer = undefined;
        this.mountSurfaceNow();
      }, remainingDelay);
      return;
    }
    try {
      this.getUIContext().postFrameCallback(
        new SurfaceMountFrameCallback((): void => {
          this.waitForArkUiFrames(remainingFrames - 1, scheduledAt);
        })
      );
    } catch {
      const elapsed = Date.now() - scheduledAt;
      const remainingDelay = Math.max(0, SURFACE_MOUNT_MIN_DELAY_MS - elapsed);
      this.surfaceMountTimer = setTimeout((): void => {
        this.surfaceMountTimer = undefined;
        this.mountSurfaceNow();
      }, remainingDelay);
    }
  }

  private mountSurfaceNow(): void {
    if (!this.hostActive || this.surfaceMounted) {
      return;
    }
    this.clearMountTimers();
    this.surfaceMounted = true;
  }

  private updateMotifLayout(contentWidthVp: number, contentHeightVp: number): void {
    const uiContext = this.getUIContext();
    let windowWidthVp = contentWidthVp;
    let windowHeightVp = contentHeightVp;
    let decorHeightVp = 0;
    try {
      const win = window.findWindow(uiContext.getWindowName());
      const props = win.getWindowProperties();
      if (props.windowRect.width > 0 && props.windowRect.height > 0) {
        windowWidthVp = uiContext.px2vp(props.windowRect.width);
        windowHeightVp = uiContext.px2vp(props.windowRect.height);
        if (props.drawableRect.height > 0) {
          decorHeightVp = uiContext.px2vp(Math.max(0, props.drawableRect.top));
        } else {
          try {
            decorHeightVp = win.getWindowDecorHeight();
          } catch {
            decorHeightVp = 0; // Tablets/fullscreen windows have no decor.
          }
        }
      }
    } catch {
      // Window not resolvable yet: fall back to the content area with no decor offset.
    }
    const layout = startWindowMotifLayout(
      windowWidthVp,
      windowHeightVp,
      decorHeightVp,
      uiContext.px2vp(this.splashIconPx)
    );
    this.motifCenterX = layout.centerX;
    this.motifCenterY = layout.centerY;
    this.motifSide = layout.side;
  }

  build() {
    Stack({ alignContent: Alignment.Center }) {
      // Seamless full-bleed brand-color handoff backdrop behind DefaultXComponent while wgpu presents its first
      // frame. The motif stays pixel-aligned with the system launch window (`startWindowIllustration`).
      Stack({ alignContent: Alignment.TopStart }) {
        if (this.splashIcon !== undefined && this.motifSide > 0) {
          Image(this.splashIcon)
            .width(this.motifSide)
            .height(this.motifSide)
            .position({
              x: this.motifCenterX - this.motifSide / 2,
              y: this.motifCenterY - this.motifSide / 2
            })
            .objectFit(ImageFit.Contain)
        }
      }
      .width('100%')
      .height('100%')
      .backgroundColor(this.splashBackground)
      .hitTestBehavior(HitTestMode.None)
      .onAreaChange((_oldArea: Area, newArea: Area) => {
        this.updateMotifLayout(Number(newArea.width), Number(newArea.height));
      })

      if (this.surfaceMounted && this.moduleName !== '') {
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
