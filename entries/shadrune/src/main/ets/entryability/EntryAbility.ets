import { EditorAbility, editorPlugins } from '@richerfu/ability-host';

export default class EntryAbility extends EditorAbility {
  public moduleName: string = 'shadrune_ability';
  // `shadrune-session` builds the material library asynchronously during Frame 1 splash,
  // so keep the native starting window up until the real workbench posts its first title.
  public bridgePlugins = editorPlugins('shadrune', { waitForWorkbenchTitle: true });
}
