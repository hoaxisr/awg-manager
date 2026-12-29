<!-- Набор «Тонкой настройки»: «Готово» — в черновик страницы. -->
<script lang="ts">
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import SettingField from './SettingField.svelte';
	import { FIELDS, fineSets, type FineSet, type Raw } from './settingKeys';
	import type { SettingsDraft } from './settingsDraft.svelte';

	interface Props {
		draft: SettingsDraft;
		set: FineSet;
		title: string;
		readonly?: boolean;
		onclose: () => void;
	}

	let { draft, set, title, readonly = false, onclose }: Props = $props();

	let typed = $state.raw<Record<string, Raw>>({});
	/** Настройки, которой у этой версии `fircd` нет, не показываем. */
	const keys = $derived(fineSets[set].filter((key) => key in draft.saved));

	function done() {
		for (const [key, raw] of Object.entries(typed)) draft.set(key, raw);
		onclose();
	}
</script>

<EditDrawer {title} ready={!readonly} touched={Object.keys(typed).length > 0} ondone={done} {onclose}>
	{#each keys as key (key)}
		<SettingField
			field={FIELDS[key]}
			value={typed[key] ?? draft.shown(key)}
			disabled={readonly}
			restart={draft.classes[key] === 'restart'}
			refused={draft.refused === key && !(key in typed)}
			interfaces={draft.interfaces}
			onchange={(v) => (typed = { ...typed, [key]: v })}
		/>
	{/each}
</EditDrawer>
