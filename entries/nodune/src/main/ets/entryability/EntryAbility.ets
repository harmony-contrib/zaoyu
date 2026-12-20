import { UIAbility } from '@kit.AbilityKit';
import { window } from '@kit.ArkUI';
import { deviceInfo } from '@kit.BasicServicesKit';
import { image } from '@kit.ImageKit';
import { hilog } from '@kit.PerformanceAnalysisKit';

const DOMAIN: number = 0x0000;
const TAG: string = 'NoduneAbility';
const WINDOW_ICON_MEDIA_NAME: string = 'window_icon';

export default class EntryAbility extends UIAbility {
  onWindowStageCreate(windowStage: window.WindowStage): void {
    windowStage.loadContent('pages/Index').then(() => {
      void this.applyMissionWindowIcon();
    }).catch(() => {
      console.error('Nodune could not load its home page');
    });
  }

  private async applyMissionWindowIcon(): Promise<void> {
    if (
      deviceInfo.sdkApiVersion < 22 ||
      (deviceInfo.deviceType !== '2in1' && deviceInfo.deviceType !== 'pc')
    ) {
      return;
    }
    let source: image.ImageSource | undefined;
    let pixelMap: image.PixelMap | undefined;
    try {
      const bytes = await this.context.resourceManager.getMediaByName(WINDOW_ICON_MEDIA_NAME);
      const buffer = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
      source = image.createImageSource(buffer);
      pixelMap = await source.createPixelMap({
        editable: false,
        desiredPixelFormat: image.PixelMapFormat.RGBA_8888
      });
      await this.context.setMissionWindowIcon(pixelMap);
    } catch (error) {
      hilog.warn(DOMAIN, TAG, 'setMissionWindowIcon failed: %{public}s', String(error));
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
}
