<!--
  Как выходить наружу: через интерфейс роутера либо через другой выход.
  Вместе не бывает — выбор одного снимает другое.
-->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { Dropdown, type DropdownOption } from '$lib/components/ui';
	import { awgTags } from '$lib/stores/awgTags';
	import { singboxTunnels } from '$lib/stores/singbox';
	import { outboundGroupLabel } from '$lib/components/routing/singboxRouter/outboundOptions';
	import { detourChoices } from '$lib/utils/cascade';
	import BindInterfacePicker from './BindInterfacePicker.svelte';

	interface Props {
		bindInterface: string;
		detour: string;
		/** Тег редактируемого туннеля — себя выбрать нельзя. */
		selfTag?: string;
		bindHint?: string;
		onchange: (bindInterface: string, detour: string) => void;
	}

	let { bindInterface, detour, selfTag = '', bindHint, onchange }: Props = $props();

	const options = $derived.by(() => {
		const list: DropdownOption[] = [
			{ value: '', label: m.singbox_via_direct() },
			...detourChoices($awgTags.data ?? [], $singboxTunnels.data ?? [], selfTag).flatMap((g) =>
				g.items.map((i) => ({ ...i, group: outboundGroupLabel(g.id) })),
			),
		];
		if (detour && !list.some((o) => o.value === detour)) {
			list.push({ value: detour, label: m.singbox_via_manual({ tag: detour }) });
		}
		return list;
	});
</script>

<BindInterfacePicker
	label=""
	value={bindInterface}
	hint={bindHint}
	onchange={(v) => onchange(v, v ? '' : detour)}
/>
<div class="via">
	<Dropdown
		id="egress-via"
		label={m.singbox_via_label()}
		value={detour}
		{options}
		hint={m.singbox_via_hint()}
		fullWidth
		onchange={(v) => onchange(v ? '' : bindInterface, v)}
	/>
</div>

<style>
	.via {
		margin-top: 12px;
	}
</style>
