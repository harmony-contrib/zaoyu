import { EditorAbility, editorPlugins } from '@richerfu/ability-host';

export default class EntryAbility extends EditorAbility {
  public moduleName: string = 'kineune_ability';
  public bridgePlugins = editorPlugins('kineune');
}
