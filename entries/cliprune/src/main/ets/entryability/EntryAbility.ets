import { ConfigurationConstant } from '@kit.AbilityKit';
import { EditorAbility, editorPlugins } from '@richerfu/ability-host';

export default class EntryAbility extends EditorAbility {
  public moduleName: string = 'cliprune_ability';
  // Dark-default editor: open the window and title bar dark from frame 0.
  public defaultColorMode: ConfigurationConstant.ColorMode = ConfigurationConstant.ColorMode.COLOR_MODE_DARK;
  public bridgePlugins = editorPlugins('cliprune');
}
