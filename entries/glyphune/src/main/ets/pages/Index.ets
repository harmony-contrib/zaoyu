import { EditorHostSurface, handleEditorBackPress } from '@richerfu/ability-host';

@Entry
@Component
struct Index {
  private readonly moduleName: string = 'glyphune_ability';

  onBackPress(): boolean {
    return handleEditorBackPress(this.getUIContext(), this.moduleName);
  }

  build() {
    Stack() {
      EditorHostSurface({
        moduleName: this.moduleName,
        splashIcon: $r('app.media.start_window_icon'),
        splashBackground: $r('app.color.start_window_background')
      })
    }
    .width('100%')
    .height('100%')
    .backgroundColor($r('app.color.start_window_background'))
  }
}
