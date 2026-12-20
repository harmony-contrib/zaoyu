import { common } from '@kit.AbilityKit';
import { deviceInfo } from '@kit.BasicServicesKit';
import { image } from '@kit.ImageKit';
import { hilog } from '@kit.PerformanceAnalysisKit';

const DOMAIN: number = 0x0000;
const TAG: string = 'EditorWindowIcon';
const WINDOW_ICON_MEDIA_NAME: string = 'window_icon';

/**
 * Applies the transparent pure-motif window/Dock icon via `setMissionWindowIcon` on PC/2in1
 * (API 22+) as soon as the main window exists, avoiding a square-icon flash before Rust starts.
 */
export async function applyInitialWindowIcon(context: common.UIAbilityContext): Promise<void> {
  if (
    deviceInfo.sdkApiVersion < 22 ||
    (deviceInfo.deviceType !== '2in1' && deviceInfo.deviceType !== 'pc')
  ) {
    return;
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
    await context.setMissionWindowIcon(pixelMap);
  } catch (error) {
    hilog.warn(DOMAIN, TAG, 'initial setMissionWindowIcon failed: %{public}s', String(error));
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
