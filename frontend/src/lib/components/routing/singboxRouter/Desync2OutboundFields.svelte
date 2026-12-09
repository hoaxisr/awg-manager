<script lang="ts">
	import { m } from '$lib/i18n';
	import { Dropdown, type DropdownOption } from '$lib/components/ui';
	import { api } from '$lib/api/client';
	import type { SingboxDesync2Profile } from '$lib/types';
	import type { DesyncDraft } from './desyncDraft';
	import DesyncAdaptiveFields from './DesyncAdaptiveFields.svelte';

	interface Props {
		draft: DesyncDraft;
		/** У сохранённого outbound'а программа задана явно — пресет её не заменяет. */
		hasProfiles?: boolean;
	}
	let { draft = $bindable(), hasProfiles = false }: Props = $props();

	// Список пресетов — у ядра (решение 12); без desync2 ручка отвечает 412.
	let presets = $state<SingboxDesync2Profile[]>([]);
	$effect(() => {
		api.singboxRouterDesync2Profiles()
			.then((list) => (presets = list))
			.catch(() => (presets = []));
	});
	// Сохранённый пресет, которого нет в списке ядра, остаётся выбранным.
	const presetOptions = $derived.by<DropdownOption[]>(() => {
		const list = presets.map((p) => ({ value: p.name, label: p.title }));
		if (draft.preset && !presets.some((p) => p.name === draft.preset)) list.push({ value: draft.preset, label: draft.preset });
		return list;
	});
</script>

<div class="field">
	<div class="lbl">preset</div>
	<Dropdown bind:value={draft.preset} options={presetOptions} fullWidth />
	<div class="type-hint">{hasProfiles ? m.routing_desync2_profiles_kept() : m.routing_desync2_preset_hint()}</div>
</div>

<DesyncAdaptiveFields bind:draft hint={m.routing_desync2_adaptive_hint()} />
