<script lang="ts">
	import { m } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import { Dropdown, type DropdownOption } from '$lib/components/ui';
	import type { EgressOptionsData } from '$lib/types';
	import {
		buildEgressDropdownOptions,
		decodeEgressValue,
		encodeEgressValue,
		type EgressSelection,
	} from '$lib/utils/egress';

	interface Props {
		id?: string;
		label?: string;
		hint?: string;
		disabled?: boolean;
		bindInterface?: string;
		detour?: string;
		excludeTag?: string;
		excludeSub?: string;
		memberSubIds?: string[];
		onchange?: (next: EgressSelection) => void;
	}

	let {
		id = 'egress-picker',
		label,
		hint,
		disabled = false,
		bindInterface = $bindable(''),
		detour = $bindable(''),
		excludeTag,
		excludeSub,
		memberSubIds,
		onchange,
	}: Props = $props();

	let catalog = $state<EgressOptionsData | null>(null);
	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let loadSeq = 0;

	const memberKey = $derived(memberSubIds ? memberSubIds.join(',') : '');
	const error = $derived(loadError === null ? '' : loadError || m.singbox_egress_load_failed());
	const combinedValue = $derived(encodeEgressValue(bindInterface, detour));
	const options = $derived<DropdownOption[]>(
		buildEgressDropdownOptions(catalog, bindInterface, detour),
	);

	$effect(() => {
		const excl = excludeTag;
		const sub = excludeSub;
		const mKey = memberKey;
		const mIds = mKey ? mKey.split(',') : memberSubIds !== undefined ? [] : undefined;
		const seq = ++loadSeq;
		loading = true;
		loadError = null;
		void api
			.singboxGetEgressOptions({ exclude: excl, excludeSub: sub, memberSubIds: mIds })
			.then((data) => {
				if (seq !== loadSeq) return;
				catalog = data;
			})
			.catch((err) => {
				if (seq !== loadSeq) return;
				catalog = null;
				loadError = err instanceof Error && err.message ? err.message : '';
			})
			.finally(() => {
				if (seq !== loadSeq) return;
				loading = false;
			});
	});

	function handleChange(rawVal: string): void {
		const next = decodeEgressValue(rawVal);
		bindInterface = next.bindInterface;
		detour = next.detour;
		onchange?.(next);
	}
</script>

<Dropdown
	{id}
	label={label ?? m.singbox_bind_label()}
	value={combinedValue}
	{options}
	{disabled}
	hint={hint ?? m.singbox_bind_hint()}
	fullWidth
	placeholder={loading ? m.singbox_bind_loading() : m.singbox_bind_default()}
	{error}
	onchange={handleChange}
/>
