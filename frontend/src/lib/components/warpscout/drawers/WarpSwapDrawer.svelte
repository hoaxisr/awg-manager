<script lang="ts">
	import { untrack } from 'svelte';
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Button, Dropdown, Toggle } from '$lib/components/ui';
	import type { DropdownOption } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type { WarpHit } from '$lib/types/warpscout';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import {
		awg3SummaryTag,
		countryFlag,
		modeLabel,
		sanitizeFilters,
		signatureProfileLabel,
		targetKey,
		targetOptionDescription,
		targetSelectable,
		warpErrorMessage,
	} from '../warpscoutUi';
	import WarpEditorShell from './WarpEditorShell.svelte';

	interface Props {
		st: FreeVpnState;
		/** Узел, на который подменяется адрес. Окно монтируется на время правки. */
		hit: WarpHit;
		onclose: () => void;
	}

	let { st, hit, onclose }: Props = $props();

	const targets = $derived(st.targets);
	// Фильтры поиска: протокол и фильтры профиля автопилота.
	const filters = $derived(st.scanFilters);
	// Сохранённая обфускация, не черновик окна обфускации.
	const globalAwg = $derived(st.ws?.config.awg);
	const autoRename = $derived(st.ws?.config.autoRename !== false);

	const options = $derived.by((): DropdownOption[] =>
		[...targets]
			.sort((a, b) => Number(targetSelectable(b)) - Number(targetSelectable(a)))
			.map((t) => ({
				value: targetKey(t.mode, t.id),
				label: `${t.name}${t.iface ? ` (${t.iface})` : ''}`,
				description: targetOptionDescription(t),
				disabled: !targetSelectable(t),
				group: modeLabel(t.mode),
			})),
	);
	const anyTarget = $derived(targets.some(targetSelectable));

	const initialTarget = untrack(() => {
		const first = targets.find(targetSelectable);
		return first ? targetKey(first.mode, first.id) : '';
	});
	let target = $state(initialTarget);
	const selectedTarget = $derived(targets.find((x) => targetKey(x.mode, x.id) === target));
	const effectiveAwg = $derived(hit.awg ?? globalAwg);
	const protoIncompatible = $derived(filters.protocol === 'wg' && selectedTarget?.mode === 'native');
	let autopilot = $state(false);
	let applying = $state(false);
	const dirty = $derived(target !== initialTarget || autopilot);

	async function submit(): Promise<void> {
		const t = selectedTarget;
		if (!t || protoIncompatible) return;
		applying = true;
		try {
			await api.warpscoutApply({
				action: 'swap',
				endpoint: hit.endpoint,
				colo: hit.colo || undefined,
				mode: t.mode,
				targetId: t.id,
				protocol: filters.protocol,
				awg: filters.protocol === 'awg' ? hit.awg : undefined,
				enableAutopilot: autopilot,
				filters: autopilot ? sanitizeFilters(filters) : undefined,
			});
			notifications.success(m.warpscout_swapped_ok({ name: t.name, endpoint: hit.endpoint }));
			onclose();
			await Promise.all([st.reload(), st.reloadTargets()]);
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			applying = false;
		}
	}
</script>

<WarpEditorShell
	title={m.warpscout_modal_swap_title()}
	description={m.freevpn_drawer_desc_swap()}
	{dirty}
	locked={applying}
	{onclose}
>
	<div class="editor-form">
		<p class="kv-desc">
			{m.warpscout_modal_new_ep()} <span class="kv-mono">{hit.endpoint}</span>
			{#if hit.colo}· {hit.colo}{/if}
			{#if hit.loc}{countryFlag(hit.loc)} {hit.loc}{/if}
		</p>
		{#if filters.protocol === 'wg'}
			<p class="kv-muted">{m.warpscout_swap_obf_wg()}</p>
		{:else if effectiveAwg}
			{@const awg3Tag = awg3SummaryTag(effectiveAwg)}
			<p class="kv-muted">
				{m.warpscout_swap_obf_awg({
					profile: signatureProfileLabel(effectiveAwg.signatureProfile),
					jc: String(effectiveAwg.jc),
					jmin: String(effectiveAwg.jmin),
					jmax: String(effectiveAwg.jmax),
				})}{#if effectiveAwg.generatedDomain} · <span class="kv-mono">{effectiveAwg.generatedDomain}</span>{/if}{#if awg3Tag} · {awg3Tag}{/if}
			</p>
		{/if}
		{#if targets.length === 0}
			<p class="field-callout-warn">{m.warpscout_no_tunnels()}</p>
		{:else}
			<Dropdown
				label={m.warpscout_field_tunnel()}
				value={target}
				{options}
				fullWidth
				onchange={(v) => (target = v)}
			/>
			{#if !anyTarget}
				<p class="field-callout-warn">{m.warpscout_no_warp_tunnels()}</p>
			{:else if protoIncompatible}
				<p class="field-callout-warn">{m.warpscout_swap_native_wg_incompatible()}</p>
			{/if}
		{/if}
		{#if !autoRename && selectedTarget}
			<p class="kv-muted">{m.warpscout_swap_autorename_off({ name: selectedTarget.name })}</p>
		{/if}
		<Toggle
			checked={autopilot}
			size="sm"
			spinner="none"
			label={m.warpscout_enable_auto_swap()}
			onchange={(v) => (autopilot = v)}
		/>
	</div>
	{#snippet actions(cancel)}
		<Button variant="primary" loading={applying} disabled={!target || !anyTarget || protoIncompatible} onclick={submit}>
			{m.warpscout_swap_btn()}
		</Button>
		<Button variant="ghost" onclick={cancel} disabled={applying}>
			{m.common_cancel()}
		</Button>
	{/snippet}
</WarpEditorShell>

<style>
	.editor-form {
		display: flex;
		flex-direction: column;
		gap: 18px;
	}
	.editor-form .kv-desc,
	.editor-form .kv-muted {
		margin: 0;
	}
</style>
