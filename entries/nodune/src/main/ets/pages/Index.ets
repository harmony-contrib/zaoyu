import { common } from '@kit.AbilityKit';
import {
  AppItem,
  APPS,
  EDITOR_COUNT,
  SUITE_CATEGORIES,
  SUITE_META,
  SUITE_VERSION,
  SuiteMeta
} from '../catalog';

const DEFAULT_META: SuiteMeta = {
  id: 'default',
  upstream: 'ArtCraft',
  category: '创作',
  symbol: '白泽',
  tagline: 'Creative suite · 造隅创意套件',
  blurb: 'Native OpenHarmony creative application powered by Rust and wgpu.',
  color: '#244D4A',
  inkDark: '#8CC4BF',
  icon: $r('app.media.app_icon')
};

@Entry
@Component
struct Index {
  @State message: string = '';
  @State query: string = '';
  @State selectedCategory: string = '全部';
  @State viewMode: 'grid' | 'table' = 'grid';
  private lastLaunchAt: number = 0;

  private metaFor(id: string): SuiteMeta {
    return SUITE_META.find((item: SuiteMeta) => item.id === id) ?? DEFAULT_META;
  }

  private filterCategories(): string[] {
    return ['全部', ...SUITE_CATEGORIES];
  }

  private editorApps(): AppItem[] {
    const q = this.query.trim().toLowerCase();
    return APPS.filter((app: AppItem) => {
      if (app.id === 'nodune') {
        return false;
      }
      if (this.selectedCategory !== '全部' && app.category !== this.selectedCategory) {
        return false;
      }
      if (q.length === 0) {
        return true;
      }
      const meta = this.metaFor(app.id);
      return (
        app.english.toLowerCase().includes(q) ||
        app.chinese.toLowerCase().includes(q) ||
        app.id.toLowerCase().includes(q) ||
        app.category.toLowerCase().includes(q) ||
        meta.symbol.toLowerCase().includes(q) ||
        meta.upstream.toLowerCase().includes(q) ||
        meta.tagline.toLowerCase().includes(q) ||
        meta.blurb.toLowerCase().includes(q)
      );
    });
  }

  private openEditor(app: AppItem): void {
    const now = Date.now();
    if (now - this.lastLaunchAt < 500) {
      return;
    }
    this.lastLaunchAt = now;
    this.message = '';
    const context = this.getUIContext().getHostContext() as common.UIAbilityContext;
    context.startAbility({
      bundleName: 'com.richerfu.' + app.id,
      moduleName: app.id,
      abilityName: 'EntryAbility'
    }).catch(() => {
      context.startAbility({
        bundleName: context.applicationInfo.name,
        moduleName: app.id,
        abilityName: 'EntryAbility'
      }).catch(() => {
        this.message = '暂时无法打开 ' + app.english + ' (' + app.chinese + ')，请确认已安装该应用。';
      });
    });
  }

  @Builder
  private TopHeader() {
    Row({ space: 12 }) {
      Image($r('app.media.nodune_icon'))
        .width(30)
        .height(30)
        .borderRadius(7)
      Text('Nodune')
        .fontSize(18)
        .fontWeight(FontWeight.Bold)
        .fontColor('#FFFFFF')
      Text('造隅工坊 · 白泽')
        .fontSize(12)
        .fontWeight(FontWeight.Medium)
        .fontColor('#8CC4BF')
        .padding({ left: 8, right: 8, top: 3, bottom: 3 })
        .backgroundColor('#193331')
        .borderRadius(5)
      Text(`${EDITOR_COUNT} Creative Apps · ${SUITE_VERSION}`)
        .fontSize(12)
        .fontColor('#8E929B')

      Blank()

      TextInput({ placeholder: '搜索应用 (名称 / 异兽 / 分类 / 功能)…', text: this.query })
        .placeholderColor('#686B73')
        .fontColor('#F2F1EE')
        .fontSize(13)
        .width(260)
        .height(34)
        .padding({ left: 12, right: 12 })
        .backgroundColor('#060607')
        .borderRadius(7)
        .border({ width: 1, color: '#2A2C32' })
        .onChange((value: string) => {
          this.query = value;
        })

      Row({ space: 2 }) {
        Text('网格')
          .fontSize(12)
          .fontWeight(this.viewMode === 'grid' ? FontWeight.Medium : FontWeight.Regular)
          .fontColor(this.viewMode === 'grid' ? '#FFFFFF' : '#8E929B')
          .padding({ left: 10, right: 10, top: 6, bottom: 6 })
          .backgroundColor(this.viewMode === 'grid' ? '#23262E' : Color.Transparent)
          .borderRadius(5)
          .onClick(() => {
            this.viewMode = 'grid';
          })
        Text('列表')
          .fontSize(12)
          .fontWeight(this.viewMode === 'table' ? FontWeight.Medium : FontWeight.Regular)
          .fontColor(this.viewMode === 'table' ? '#FFFFFF' : '#8E929B')
          .padding({ left: 10, right: 10, top: 6, bottom: 6 })
          .backgroundColor(this.viewMode === 'table' ? '#23262E' : Color.Transparent)
          .borderRadius(5)
          .onClick(() => {
            this.viewMode = 'table';
          })
      }
      .padding(2)
      .backgroundColor('#0A0B0D')
      .borderRadius(7)
      .border({ width: 1, color: '#26282E' })
    }
    .width('100%')
    .height(56)
    .padding({ left: 24, right: 24 })
    .backgroundColor('#111316')
    .border({ width: { bottom: 1 }, color: '#26282E' })
  }

  @Builder
  private CategoryBar() {
    Row({ space: 8 }) {
      ForEach(this.filterCategories(), (category: string) => {
        Text(category)
          .fontSize(12)
          .fontWeight(this.selectedCategory === category ? FontWeight.Medium : FontWeight.Regular)
          .fontColor(this.selectedCategory === category ? '#FFFFFF' : '#8E929B')
          .padding({ left: 12, right: 12, top: 5, bottom: 5 })
          .backgroundColor(this.selectedCategory === category ? '#23262E' : '#16181D')
          .borderRadius(6)
          .border({ width: 1, color: this.selectedCategory === category ? '#3A3E4A' : '#23252C' })
          .onClick(() => {
            this.selectedCategory = category;
          })
      }, (category: string) => category)
    }
    .width('100%')
    .padding({ left: 24, right: 24, top: 12, bottom: 4 })
  }

  @Builder
  private AppCard(app: AppItem) {
    Column() {
      // Top signature color bar
      Row()
        .width('100%')
        .height(3)
        .backgroundColor(this.metaFor(app.id).color)

      // Top hairline metadata strip (craft-launcher card_parts::top_strip)
      Row() {
        Text(SUITE_VERSION)
          .fontSize(12)
          .fontWeight(FontWeight.Bold)
          .fontColor(this.metaFor(app.id).inkDark)
        Text(' · ' + this.metaFor(app.id).upstream)
          .fontSize(11)
          .fontColor('#7A7E87')
        Blank()
        Text(app.chinese + ' · ' + this.metaFor(app.id).symbol)
          .fontSize(12)
          .fontWeight(FontWeight.Medium)
          .fontColor('#B8BBC2')
      }
      .width('100%')
      .height(34)
      .padding({ left: 16, right: 16 })
      .backgroundColor('#141519')
      .border({ width: { bottom: 1 }, color: '#23252C' })

      // Card body
      Column({ space: 12 }) {
        Row({ space: 14 }) {
          Image(this.metaFor(app.id).icon)
            .width(52)
            .height(52)
            .borderRadius(12)
            .border({ width: 1, color: '#2C2F37' })
          Column({ space: 4 }) {
            Row({ space: 8 }) {
              Text(app.english)
                .fontSize(20)
                .fontWeight(FontWeight.Bold)
                .fontColor('#FFFFFF')
              Text(app.available ? '已集成' : app.status)
                .fontSize(10)
                .fontWeight(FontWeight.Medium)
                .fontColor(app.available ? '#3FD6B8' : '#8E929B')
                .padding({ left: 6, right: 6, top: 2, bottom: 2 })
                .backgroundColor(app.available ? '#112A26' : '#1E2026')
                .borderRadius(4)
            }
            Text(this.metaFor(app.id).tagline)
              .fontSize(12)
              .fontColor(this.metaFor(app.id).inkDark)
              .maxLines(1)
              .textOverflow({ overflow: TextOverflow.Ellipsis })
          }
          .layoutWeight(1)
          .alignItems(HorizontalAlign.Start)
        }
        .width('100%')

        Text(this.metaFor(app.id).blurb)
          .fontSize(12)
          .fontColor('#9A9DA6')
          .lineHeight(18)
          .maxLines(2)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
          .width('100%')

        Row() {
          Text('com.richerfu.' + app.id)
            .fontSize(11)
            .fontColor('#5E626B')
          Blank()
          if (app.available) {
            Button('打开')
              .type(ButtonType.Normal)
              .fontSize(12)
              .fontWeight(FontWeight.Bold)
              .fontColor('#0B0B0C')
              .backgroundColor('#FFFFFF')
              .height(30)
              .padding({ left: 16, right: 16 })
              .borderRadius(6)
              .onClick(() => this.openEditor(app))
          }
        }
        .width('100%')
        .padding({ top: 4 })
      }
      .width('100%')
      .padding(16)
    }
    .width('100%')
    .backgroundColor('#17181C')
    .borderRadius(12)
    .border({ width: 1, color: '#262830' })
    .clip(true)
  }

  @Builder
  private AppRow(app: AppItem) {
    Row({ space: 14 }) {
      Row()
        .width(4)
        .height(36)
        .borderRadius(2)
        .backgroundColor(this.metaFor(app.id).color)
      Image(this.metaFor(app.id).icon)
        .width(38)
        .height(38)
        .borderRadius(9)
      Column({ space: 2 }) {
        Row({ space: 8 }) {
          Text(app.english)
            .fontSize(16)
            .fontWeight(FontWeight.Bold)
            .fontColor('#FFFFFF')
          Text(app.chinese + ' · ' + this.metaFor(app.id).symbol)
            .fontSize(13)
            .fontColor('#B8BBC2')
          Text(this.metaFor(app.id).upstream)
            .fontSize(11)
            .fontColor('#7A7E87')
        }
        Text(this.metaFor(app.id).tagline)
          .fontSize(12)
          .fontColor('#8E929B')
      }
      .alignItems(HorizontalAlign.Start)
      .layoutWeight(1)

      Text(SUITE_VERSION)
        .fontSize(12)
        .fontWeight(FontWeight.Bold)
        .fontColor(this.metaFor(app.id).inkDark)
        .margin({ right: 8 })

      if (app.available) {
        Button('打开')
          .type(ButtonType.Normal)
          .fontSize(12)
          .fontWeight(FontWeight.Bold)
          .fontColor('#0B0B0C')
          .backgroundColor('#FFFFFF')
          .height(30)
          .padding({ left: 16, right: 16 })
          .borderRadius(6)
          .onClick(() => this.openEditor(app))
      }
    }
    .width('100%')
    .padding({ left: 16, right: 16, top: 12, bottom: 12 })
    .backgroundColor('#17181C')
    .borderRadius(10)
    .border({ width: 1, color: '#25272F' })
  }

  build() {
    Column() {
      this.TopHeader()

      if (this.message.length > 0) {
        Row({ space: 12 }) {
          Text(this.message)
            .fontSize(13)
            .fontColor('#FF9EA6')
            .layoutWeight(1)
          Text('关闭')
            .fontSize(12)
            .fontColor('#FFFFFF')
            .onClick(() => {
              this.message = '';
            })
        }
        .width('100%')
        .padding({ left: 24, right: 24, top: 10, bottom: 10 })
        .backgroundColor('#281419')
        .border({ width: { bottom: 1 }, color: '#5C232C' })
      }

      if (SUITE_CATEGORIES.length > 1) {
        this.CategoryBar()
      }

      Scroll() {
        Column({ space: 16 }) {
          if (this.viewMode === 'grid') {
            GridRow({
              columns: { sm: 1, md: 2, lg: 3 },
              gutter: { x: 16, y: 16 }
            }) {
              ForEach(this.editorApps(), (app: AppItem) => {
                GridCol() {
                  this.AppCard(app)
                }
              }, (app: AppItem) => app.id)
            }
            .width('100%')
          } else {
            Column({ space: 8 }) {
              ForEach(this.editorApps(), (app: AppItem) => {
                this.AppRow(app)
              }, (app: AppItem) => app.id)
            }
            .width('100%')
          }
        }
        .width('100%')
        .padding({ left: 24, right: 24, top: 16, bottom: 28 })
      }
      .layoutWeight(1)
      .width('100%')
      .scrollBar(BarState.Auto)
    }
    .width('100%')
    .height('100%')
    .backgroundColor('#111316')
  }
}
