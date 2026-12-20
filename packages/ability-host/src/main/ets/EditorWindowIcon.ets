import { common } from '@kit.AbilityKit';
import { deviceInfo } from '@kit.BasicServicesKit';
import { image } from '@kit.ImageKit';
import { hilog } from '@kit.PerformanceAnalysisKit';

const DOMAIN: number = 0x0000;
const TAG: string = 'EditorWindowIcon';
const WINDOW_ICON_MEDIA_NAME: string = 'window_icon';

/** AppStorage key signaling that the initial window-icon step has settled for the current stage. */
export const EDITOR_WINDOW_ICON_READY_KEY: string = 'editorWindowIconReady';

export function supportsInitialWindowIcon(): boolean {
  return (
    deviceInfo.sdkApiVersion >= 22 &&
    (deviceInfo.deviceType === '2in1' || deviceInfo.deviceType === 'pc')
  );
}

/** Holds decoded `window_icon` resources until applied or discarded. */
export class PreparedWindowIcon {
  private source?: image.ImageSource;
  private pixelMap?: image.PixelMap;

  constructor(source: image.ImageSource, pixelMap: image.PixelMap) {
    this.source = source;
    this.pixelMap = pixelMap;
  }

  public getPixelMap(): image.PixelMap | undefined {
    return this.pixelMap;
  }

  public async release(): Promise<void> {
    const pixelMap = this.pixelMap;
    this.pixelMap = undefined;
    if (pixelMap !== undefined) {
      try {
        await pixelMap.release();
      } catch {
        // Ignore release errors during teardown.
      }
    }
    const source = this.source;
    this.source = undefined;
    if (source !== undefined) {
      try {
        await source.release();
      } catch {
        // Ignore release errors during teardown.
      }
    }
  }
}

/**
 * Decodes the transparent pure-motif `window_icon` in parallel with `windowStage.loadContent`
 * on PC/2in1 (API 22+) so `setMissionWindowIcon` can run immediately once the window exists.
 */
export async function prepareInitialWindowIcon(
  context: common.UIAbilityContext
): Promise<PreparedWindowIcon | undefined> {
  if (!supportsInitialWindowIcon()) {
    return undefined;
  }
  let source: image.ImageSource | undefined;
  let pixelMap: image.PixelMap | undefined;
  try {
    const bytes = await context.resourceManager.getMediaByName(WINDOW_ICON_MEDIA_NAME);
    const buffer = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
    source = image.createImageSource(buffer);
    pixelMap = await source.createPixelMap({
      editable: false,
      desiredPixelFormat: image.PixelMapFormat.RGBA_8888
    });
    const prepared = new PreparedWindowIcon(source, pixelMap);
    source = undefined;
    pixelMap = undefined;
    return prepared;
  } catch (error) {
    hilog.warn(DOMAIN, TAG, 'prepare window_icon failed: %{public}s', String(error));
    return undefined;
  } finally {
    if (pixelMap !== undefined) {
      try {
        await pixelMap.release();
      } catch {
        // Ignore release errors during teardown.
      }
    }
    if (source !== undefined) {
      try {
        await source.release();
      } catch {
        // Ignore release errors during teardown.
      }
    }
  }
}

/**
 * Applies a previously prepared `window_icon` via `setMissionWindowIcon` and always releases
 * the decoded `PixelMap` and `ImageSource` afterwards.
 */
export async function applyPreparedWindowIcon(
  context: common.UIAbilityContext,
  preparedPromise: Promise<PreparedWindowIcon | undefined>
): Promise<void> {
  let prepared: PreparedWindowIcon | undefined;
  try {
    prepared = await preparedPromise;
    const pixelMap = prepared?.getPixelMap();
    if (pixelMap !== undefined) {
      await context.setMissionWindowIcon(pixelMap);
    }
  } catch (error) {
    hilog.warn(DOMAIN, TAG, 'initial setMissionWindowIcon failed: %{public}s', String(error));
  } finally {
    if (prepared !== undefined) {
      await prepared.release();
    }
  }
}

/** Releases a prepared `window_icon` without applying it (for example if `loadContent` fails). */
export async function releasePreparedWindowIcon(
  preparedPromise: Promise<PreparedWindowIcon | undefined>
): Promise<void> {
  try {
    const prepared = await preparedPromise;
    if (prepared !== undefined) {
      await prepared.release();
    }
  } catch {
    // Ignore errors when discarding an unused icon preparation.
  }
}

/**
 * Applies the transparent pure-motif window/Dock icon via `setMissionWindowIcon` on PC/2in1
 * (API 22+) as soon as the main window exists, avoiding a square-icon flash before Rust starts.
 */
export async function applyInitialWindowIcon(context: common.UIAbilityContext): Promise<void> {
  await applyPreparedWindowIcon(context, prepareInitialWindowIcon(context));
}
