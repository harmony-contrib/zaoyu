import { common } from '@kit.AbilityKit';
import { AppItem, APPS } from '../catalog';

interface SuiteMeta {
  id: string;
  upstream: string;
  symbol: string;
  tagline: string;
  blurb: string;
  color: string;
  inkDark: string;
  icon: Resource;
}

const DEFAULT_META: SuiteMeta = {
  id: 'default',
  upstream: 'ArtCraft',
  symbol: '白泽',
  tagline: 'Creative suite · 造隅创意套件',
  blurb: 'Native OpenHarmony creative application powered by Rust and wgpu.',
  color: '#244D4A',
  inkDark: '#8CC4BF',
  icon: $r('app.media.app_icon')
};

const SUITE_META: SuiteMeta[] = [
  {
    id: 'pixrune',
    upstream: 'PhotoCraft',
    symbol: '凤凰',
    tagline: 'Image editing · 图像编辑、图层与基础修图',
    blurb: 'Layers, masks, non-destructive adjustments, retouching and RAW photo workflow.',
    color: '#0C7E86',
    inkDark: '#5BC8D0',
    icon: $r('app.media.pixrune_icon')
  },
  {
    id: 'vecrune',
    upstream: 'VectorCraft',
    symbol: '应龙',
    tagline: 'Vector illustration · 矢量绘图与插画',
    blurb: 'Pen and bezier tools, boolean path operations, multi-artboard layout and crisp SVG/PDF export.',
    color: '#4F668F',
    inkDark: '#8FA9D6',
    icon: $r('app.media.vecrune_icon')
  },
  {
    id: 'cliprune',
    upstream: 'FilmCraft',
    symbol: '驳',
    tagline: 'Video editing, color & sound · 视频剪辑与时间线编辑',
    blurb: 'Multi-track timeline editing, node/wheel color grading, keyframe effects and audio mixing.',
    color: '#C57738',
    inkDark: '#E8A46B',
    icon: $r('app.media.cliprune_icon')
  },
  {
    id: 'lutrune',
    upstream: 'LightCraft',
    symbol: '金乌',
    tagline: 'Photo library & raw develop · 照片管理与 RAW 调色',
    blurb: 'Catalog organization, star/color ratings, non-destructive RAW development and film presets.',
    color: '#176359',
    inkDark: '#5EBAA9',
    icon: $r('app.media.lutrune_icon')
  },
  {
    id: 'pagrune',
    upstream: 'PDFCraft',
    symbol: 'PDF 页面与书签',
    tagline: 'PDF reading & markup · PDF 阅读、整理与编辑',
    blurb: 'Fast PDF viewing, highlights and annotations, page organization, signing and redaction.',
    color: '#9E3946',
    inkDark: '#DF7B88',
    icon: $r('app.media.pagrune_icon')
  },
  {
    id: 'motrune',
    upstream: 'EffectCraft',
    symbol: '毕方',
    tagline: 'Motion graphics & VFX · 动态图形与视觉特效',
    blurb: 'Keyframe graph animation, procedural effects, 2D/3D layer compositing and motion design.',
    color: '#535398',
    inkDark: '#9898DE',
    icon: $r('app.media.motrune_icon')
  },
  {
    id: 'layrune',
    upstream: 'DesignCraft',
    symbol: '麒麟',
    tagline: 'Page layout & publishing · 页面排版与出版设计',
    blurb: 'Master pages, baseline grids, linked text frames, typography styles and preflight print export.',
    color: '#62708C',
    inkDark: '#9FB0D1',
    icon: $r('app.media.layrune_icon')
  },
  {
    id: 'framune',
    upstream: 'FigCraft',
    symbol: '旋龟',
    tagline: 'Interface design & prototyping · 界面设计与交互原型',
    blurb: 'Auto-layout frames, reusable components, design tokens, interactive flows and vector canvas.',
    color: '#A74C57',
    inkDark: '#E08893',
    icon: $r('app.media.framune_icon')
  },
  {
    id: 'texune',
    upstream: 'TextureCraft',
    symbol: '狰',
    tagline: '3D texture painting · 三维模型纹理绘制',
    blurb: 'Real-time PBR viewport painting, smart materials, procedural masks and multi-channel map export.',
    color: '#7C624D',
    inkDark: '#C4A58B',
    icon: $r('app.media.texune_icon')
  },
  {
    id: 'shadrune',
    upstream: 'MaterialCraft',
    symbol: '辟邪',
    tagline: 'Procedural material authoring · 节点式程序化材质制作',
    blurb: 'Node-based procedural noises, patterns and filters compiling live into PBR texture maps.',
    color: '#7D598A',
    inkDark: '#BE96CC',
    icon: $r('app.media.shadrune_icon')
  },
  {
    id: 'quilrune',
    upstream: 'WordCraft',
    symbol: '文档与钢笔',
    tagline: 'Writing & document design · 文档写作与文字处理',
    blurb: 'Structured long-form writing, styles, tables, footnotes, track changes and print-ready pages.',
    color: '#296C98',
    inkDark: '#6EB2DE',
    icon: $r('app.media.quilrune_icon')
  },
  {
    id: 'sonune',
    upstream: 'SoundCraft',
    symbol: '谛听',
    tagline: 'Audio recording & mixing · 录音、音频编辑与混音',
    blurb: 'Waveform and spectral editing, multi-track arrangement, real-time EQ/dynamics and mastering.',
    color: '#3E6479',
    inkDark: '#7FAAC2',
    icon: $r('app.media.sonune_icon')
  },
  {
    id: 'deckune',
    upstream: 'DeckCraft',
    symbol: '幻灯片与图表',
    tagline: 'Presentations & slide shows · 幻灯片制作与演示',
    blurb: 'Slide masters, built-in themes, speaker notes, vector diagrams and smooth transitions.',
    color: '#BB7334',
    inkDark: '#E6A367',
    icon: $r('app.media.deckune_icon')
  },
  {
    id: 'dimrune',
    upstream: 'CADCraft',
    symbol: '赑屃',
    tagline: 'CAD drafting & engineering · 计算机辅助制图',
    blurb: 'Precision 2D/3D drafting, object snaps, layers, dimensions, command line and DWG/DXF support.',
    color: '#467C79',
    inkDark: '#82BDBA',
    icon: $r('app.media.dimrune_icon')
  },
  {
    id: 'gridrune',
    upstream: 'GridCraft',
    symbol: '单元格与数据图表',
    tagline: 'Spreadsheets & data analysis · 电子表格与数据分析',
    blurb: 'Fast formula engine, pivot tables, charts, conditional formatting and XLSX/CSV workbooks.',
    color: '#397A55',
    inkDark: '#77BF96',
    icon: $r('app.media.gridrune_icon')
  },
  {
    id: 'modune',
    upstream: 'Craft Anything',
    symbol: '獬豸',
    tagline: 'Software exploration & building · 软件探索与应用构建',
    blurb: 'Find out how any software works, then craft your own with an extensible workbench.',
    color: '#967229',
    inkDark: '#D4AF63',
    icon: $r('app.media.modune_icon')
  },
  {
    id: 'visrune',
    upstream: 'ArtCraft Studio',
    symbol: '鲲鹏',
    tagline: 'Generative visual studio · AI 图像与视频创作',
    blurb: 'Unified creative studio for AI image, video, audio and 3D stage generation.',
    color: '#BD6E5B',
    inkDark: '#E6A190',
    icon: $r('app.media.visrune_icon')
  }
];

@Entry
@Component
struct Index {
  @State message: string = '';
  @State query: string = '';
  @State viewMode: 'grid' | 'table' = 'grid';

  private metaFor(id: string): SuiteMeta {
    return SUITE_META.find((item: SuiteMeta) => item.id === id) ?? DEFAULT_META;
  }

  private editorApps(): AppItem[] {
    const q = this.query.trim().toLowerCase();
    return APPS.filter((app: AppItem) => {
      if (app.id === 'nodune') {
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
        meta.symbol.toLowerCase().includes(q) ||
        meta.upstream.toLowerCase().includes(q) ||
        meta.tagline.toLowerCase().includes(q) ||
        meta.blurb.toLowerCase().includes(q)
      );
    });
  }

  private openEditor(app: AppItem): void {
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
      Text('17 Creative Apps · v0.21.0')
        .fontSize(12)
        .fontColor('#8E929B')

      Blank()

      TextInput({ placeholder: '搜索应用 (名称 / 异兽 / 功能 / 原型)…', text: this.query })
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
    .backgroundColor('#121316')
    .border({ width: { bottom: 1 }, color: '#26282E' })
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
        Text('v0.21.0')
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

      Text('v0.21.0')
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
        .padding({ left: 24, right: 24, top: 20, bottom: 28 })
      }
      .layoutWeight(1)
      .width('100%')
      .scrollBar(BarState.Auto)
    }
    .width('100%')
    .height('100%')
    .backgroundColor('#121316')
  }
}
