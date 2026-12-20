import { window } from '@kit.ArkUI';
import { BusinessError, deviceInfo } from '@kit.BasicServicesKit';
import { hilog } from '@kit.PerformanceAnalysisKit';

const DOMAIN: number = 0x0000;
const TAG: string = 'EditorStartingWindow';

// HarmonyOS force-removes the starting window after 5000ms if an app never calls
// `removeStartingWindow()`. Keep a safety cap below that cutoff while leaving ample
// headroom for cold first-run shader compilation on heavy 3D editors.
const STARTING_WINDOW_FALLBACK_MS: number = 4500;

interface StartingWindowTracker {
  createdAt: number;
  removed: boolean;
  titleCount: number;
  fallbackTimer?: number;
}

/**
 * Coordinates manual dismissal of HarmonyOS's native full-bleed starting window
 * (`enable.remove.starting.window`) once the editor's first real frame has landed.
 */
export class StartingWindowGate {
  private static readonly trackers: Map<window.WindowStage, StartingWindowTracker> = new Map();

  public static register(windowStage: window.WindowStage): void {
    StartingWindowGate.unregister(windowStage);
    if (deviceInfo.sdkApiVersion < 14) {
      return;
    }
    const tracker: StartingWindowTracker = {
      createdAt: Date.now(),
      removed: false,
      titleCount: 0
    };
    tracker.fallbackTimer = setTimeout((): void => {
      tracker.fallbackTimer = undefined;
      StartingWindowGate.remove(windowStage, 'fallback-timeout');
    }, STARTING_WINDOW_FALLBACK_MS);
    StartingWindowGate.trackers.set(windowStage, tracker);
  }

  public static unregister(windowStage?: window.WindowStage): void {
    if (windowStage === undefined) {
      return;
    }
    const tracker = StartingWindowGate.trackers.get(windowStage);
    if (tracker === undefined) {
      return;
    }
    if (tracker.fallbackTimer !== undefined) {
      clearTimeout(tracker.fallbackTimer);
      tracker.fallbackTimer = undefined;
    }
    tracker.removed = true;
    StartingWindowGate.trackers.delete(windowStage);
  }

  public static onWindowAction(
    windowStage: window.WindowStage,
    action: string,
    waitForWorkbenchTitle: boolean
  ): void {
    const tracker = StartingWindowGate.trackers.get(windowStage);
    if (tracker === undefined || tracker.removed) {
      return;
    }
    if (action === 'set-title') {
      tracker.titleCount += 1;
      if (waitForWorkbenchTitle && tracker.titleCount >= 2) {
        StartingWindowGate.remove(windowStage, 'workbench-title');
      }
      return;
    }
    if (action === 'set-window-icon' && !waitForWorkbenchTitle) {
      StartingWindowGate.remove(windowStage, 'set-window-icon');
    }
  }

  public static remove(windowStage: window.WindowStage | undefined, reason: string): void {
    if (windowStage === undefined) {
      return;
    }
    const tracker = StartingWindowGate.trackers.get(windowStage);
    if (tracker === undefined || tracker.removed) {
      return;
    }
    tracker.removed = true;
    if (tracker.fallbackTimer !== undefined) {
      clearTimeout(tracker.fallbackTimer);
      tracker.fallbackTimer = undefined;
    }
    StartingWindowGate.trackers.delete(windowStage);

    const startedAt = tracker.createdAt;
    const calledAt = Date.now();
    try {
      windowStage.removeStartingWindow().then((): void => {
        hilog.info(
          DOMAIN,
          TAG,
          'removeStartingWindow OK reason=%{public}s elapsed=%{public}dms rpc=%{public}dms',
          reason,
          Date.now() - startedAt,
          Date.now() - calledAt
        );
      }).catch((error: BusinessError): void => {
        hilog.warn(
          DOMAIN,
          TAG,
          'removeStartingWindow failed reason=%{public}s code=%{public}d msg=%{public}s',
          reason,
          error?.code ?? -1,
          String(error?.message ?? error)
        );
      });
    } catch (error) {
      hilog.warn(
        DOMAIN,
        TAG,
        'removeStartingWindow threw reason=%{public}s err=%{public}s',
        reason,
        String(error)
      );
    }
  }
}
