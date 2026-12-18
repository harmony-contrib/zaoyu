import { EditorHostSurface, handleEditorBackPress } from '@richerfu/ability-host';

@Entry
@Component
struct Index {
  private readonly moduleName: string = 'beatrune_ability';

  onBackPress(): boolean {
    return handleEditorBackPress(this.getUIContext(), this.moduleName);
  }

  build() {
    Stack() {
      EditorHostSurface({
        moduleName: this.moduleName,
        splashIcon: $r('app.media.start_window_icon'),
        splashBrand: $r('app.media.start_window_brand')
      })
    }
    .width('100%')
    .height('100%')
    .backgroundColor('#111316')
  }
}
