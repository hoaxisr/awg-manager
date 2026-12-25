<!-- «Если связь пропала»: менять ли сервер самому и как часто его проверять. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { Button, ConfirmModal, Dropdown, FormToggle, SideDrawer } from '$lib/components/ui';
	import type { AutoswapRow, CheckPatch, TunnelCheck } from './api';
	import { every } from './outage';
	import { cityName } from './places';
	import WarpNotice from './WarpNotice.svelte';

	interface Props {
		auto: AutoswapRow;
		check: TunnelCheck;
		locale: string;
		saving: boolean;
		/** Только то, что изменили. */
		onsave: (change: { enabled?: boolean; check?: CheckPatch }) => void;
		onclose: () => void;
	}

	let { auto, check, locale, saving, onsave, onclose }: Props = $props();

	const INTERVALS = [30, 45, 60, 120, 300];
	const THRESHOLDS = [2, 3, 4, 5];

	// Правится копия, снятая при открытии: события во время правки ввод не затирают.
	const initial = untrack(() => ({ ...check.settings, enabled: auto.enabled, checked: check.settings.enabled }));
	let enabled = $state(initial.enabled);
	let interval = $state(String(initial.intervalSec));
	let threshold = $state(String(initial.failThreshold));
	let asking = $state(false);

	/** Значения из записи может не быть среди готовых. */
	const options = (values: number[], own: number, label: (n: number) => string) =>
		[...new Set([...values, own])].sort((a, b) => a - b).map((n) => ({ value: String(n), label: label(n) }));

	const edited = $derived(
		enabled !== initial.enabled || Number(interval) !== initial.intervalSec || Number(threshold) !== initial.failThreshold,
	);
	const patch = $derived<CheckPatch>({
		// Без проверки обрыв некому заметить: менять сервер — значит и проверять его.
		...(enabled && !initial.checked && { enabled: true }),
		...(Number(interval) !== initial.intervalSec && { intervalSec: Number(interval) }),
		...(Number(threshold) !== initial.failThreshold && { failThreshold: Number(threshold) }),
	});
	const change = $derived({
		...(enabled !== initial.enabled && { enabled }),
		...(Object.keys(patch).length > 0 && { check: patch }),
	});
	const skipped = $derived(check.settings.excludeColos.map((c) => cityName(c, locale) || c).join(', '));

	function save(): void {
		if (Object.keys(change).length === 0) onclose();
		else onsave(change);
	}

	function requestClose(): void {
		if (saving || asking) return;
		if (edited) asking = true;
		else onclose();
	}
</script>

<SideDrawer open title={m.m_freevpn_if_down()} onClose={requestClose}>
	<div class="editor">
		<p>{m.m_freevpn_if_down_desc()}</p>
		<FormToggle size="sm" label={m.m_freevpn_if_down_toggle()} bind:checked={enabled} disabled={saving} />
		{#if !initial.checked}
			<WarpNotice tone="warn" text={enabled ? m.m_freevpn_if_down_check_on() : ''}>{m.m_freevpn_if_down_check_off()}</WarpNotice>
		{/if}
		<div>
			<h3 class="editor-group-title">{m.m_freevpn_if_down_when()}</h3>
			<ul>
				<li>{m.m_freevpn_if_down_silent()}</li>
				{#if skipped}<li>{m.m_freevpn_if_down_moved({ cities: skipped })}</li>{/if}
				<li>{m.m_freevpn_if_down_bypass()}</li>
			</ul>
		</div>
		<h3 class="editor-group-title">{m.m_freevpn_if_down_check()}</h3>
		<Dropdown
			label={m.m_freevpn_if_down_interval()}
			bind:value={interval}
			options={options(INTERVALS, initial.intervalSec, every)}
			disabled={saving}
			fullWidth
		/>
		<Dropdown
			label={m.m_freevpn_if_down_threshold()}
			bind:value={threshold}
			options={options(THRESHOLDS, initial.failThreshold, (count) => m.m_freevpn_after_fails({ count }))}
			disabled={saving}
			fullWidth
		/>
	</div>
	{#snippet footer()}
		<div class="kv-actions footer">
			<Button variant="primary" size="md" loading={saving} onclick={save}>{m.common_save()}</Button>
			<Button size="md" disabled={saving} onclick={requestClose}>{m.common_cancel()}</Button>
		</div>
	{/snippet}
</SideDrawer>

<ConfirmModal
	open={asking}
	title={m.editor_discard_title()}
	message={m.editor_discard_message()}
	confirmLabel={m.editor_discard_confirm()}
	cancelLabel={m.routing_page_stay()}
	onConfirm={onclose}
	onClose={() => (asking = false)}
/>

<style>
	.editor {
		display: flex;
		flex-direction: column;
		gap: 14px;
		font-size: 14px;
	}
	p {
		margin: 0;
	}
	ul {
		margin: 8px 0 0;
		padding-left: 20px;
		list-style: disc;
	}
	li {
		padding: 2px 0;
	}
	/* Подвал шторки прижимает кнопки вправо, а здесь они слева. */
	.footer {
		flex: 1;
		margin-top: 0;
	}
</style>
