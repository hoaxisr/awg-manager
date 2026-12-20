<script lang="ts">
	import { modeName } from '$lib/utils/connectionsView';
	import { onMount } from 'svelte';
	import { m } from '$lib/i18n';
	import { api } from '$lib/api/client';

	import { Button, Modal } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { ipToHostCidr } from '$lib/utils/domainUtils';
	let {
		engine,
		flowId,
		disabled,
		onSaving,
		mode,
		ip = '',
		domain = '',
		prefix = '',
		transport,
		onclose,
	}: {
		engine: string;
		flowId: string;
		disabled: boolean;
		onSaving: (value: boolean) => void;
		mode: string;
		ip?: string;
		domain?: string;
		prefix?: string;
		transport: boolean;
		onclose: () => void;
	} = $props();
	const sb = $derived(engine === 'singbox');
	let options = $state<Awaited<ReturnType<typeof api.connectionOptions>>>(),
		groups = $state<Awaited<ReturnType<typeof api.flowGroups>>>([]);
	let partial = $state(false),
		staleEdit = $state(false),
		accepted = $state(false);
	type FlowError = { code: string; info?: string } | null;
	let errorState = $state<FlowError>(null),
		saving = $state(false),
		loading = $state(true);
	function captureError(e: unknown): Exclude<FlowError, null> {
		const b = (e as { body?: { code?: string; data?: { position: number; outbound: string } } })?.body;
		const info = b?.data ? ' #' + b.data.position + ' → ' + b.data.outbound : '';
		const code = b?.code ?? '';
		if (code === 'FLOW_PARTIAL') {
			partial = true;
			accepted = false;
		} else if (
			code === 'FLOW_CHANGED' ||
			!['FLOW_BUSY', 'FLOW_DISABLED', 'FLOW_SHADOW', 'FLOW_DUPLICATE', 'FLOW_PROTECTED', 'FLOW_TARGET', 'FLOW_READ'].includes(code)
		) {
			staleEdit = true;
		}
		return { code, info };
	}
	function formatError(err: Exclude<FlowError, null>): string {
		const info = err.info ?? '';
		switch (err.code) {
			case 'LOAD_AGAIN':
				return m.ce_again();
			case 'FLOW_BUSY':
				return m.cx_busy();
			case 'FLOW_PARTIAL':
				return m.ce_overlap();
			case 'FLOW_DISABLED':
				return m.ce_disabled();
			case 'FLOW_SHADOW':
				return m.cx_shadow() + info;
			case 'FLOW_DUPLICATE':
				return m.cx_duplicate() + info;
			case 'FLOW_PROTECTED':
				return m.cx_protect();
			case 'FLOW_TARGET':
				return m.cx_target();
			case 'FLOW_READ':
				return m.cx_read();
			case 'FLOW_CHANGED':
				return m.cx_retry();
			default:
				return m.cx_unknown();
		}
	}
	let errorText = $derived(errorState ? formatError(errorState) : '');
	let immediate = $derived(sb && mode === 'fakeip-tun'),
		confirmed = $state(false);
	let kind = $state(''),
		dest = $state(''),
		out = $state(''),
		position = $state(0);
	let targets = $derived.by(() => {
		const host = ip && ipToHostCidr(ip);
		const items = [];
		const name = domain.toLowerCase().replace(/\.$/, '');
		if (
			name.length <= 253 &&
			name.split('.').every((x) => x.length <= 63 && !x.endsWith('-')) &&
			/^(?:[a-z0-9][a-z0-9-]*\.)+[a-z0-9-]*[a-z][a-z0-9-]*$/.test(name)
		) {
			items.push({ id: 'domain', label: m.ip_inspect_quick_add_target_exact(), value: name });
			if (name.split('.').length >= 2) items.push({ id: 'suffix', label: m.ce_suffix(), value: name });
		}
		if (host) items.push({ id: 'host', label: m.ip_inspect_quick_add_target_host(), value: host });
		if (host && prefix && prefix !== host && !prefix.endsWith('/0'))
			items.push({ id: 'prefix', label: m.ip_inspect_quick_add_target_prefix(), value: prefix });
		return items;
	});
	let target = $derived(targets.find((t) => t.id === kind) ?? targets[0]);
	let matcher = $derived(['host', 'prefix'].includes(target?.id) ? 'cidr' : target?.id);
	let compatible = $derived(groups.filter((g) => matcher !== 'cidr' || !g.interface.includes('dns')));
	const readGroups = () => api.flowGroups();
	onMount(() => {
		let stale = false;
		async function load() {
			try {
				if (sb) {
					const o = await api.connectionOptions();
					if (stale) return;
					if (o.mode !== mode) throw new Error();
					options = o;
					position = o.end;
				} else if (engine === 'firc') {
					const list = await readGroups();
					if (!stale) groups = list;
				} else throw new Error();
			} catch {
				errorState = { code: 'LOAD_AGAIN' };
			} finally {
				loading = false;
			}
		}
		void load();
		return () => {
			stale = true;
		};
	});
	async function submit() {
		if (disabled || staleEdit || (partial && !accepted) || !target || !dest || saving || (immediate && !confirmed))
			return;
		saving = true;
		onSaving(true);
		errorState = null;
		const { value } = target;
		try {
			if (sb) {
				if (!options) return;
				await api.saveConnectionRule({
					flowId,
					mode,
					revision: options.revision,
					confirmed: immediate && confirmed,
					index: dest === 'new' ? position : Number(dest),
					insert: dest === 'new',
					kind: matcher,
					value,
					outbound: dest === 'new' ? out : '',
				});
				notifications.success(immediate ? m.ce_written() : m.ce_saved());
			} else {
				const g = compatible.find((x) => x.id === dest);
				if (!g || !g.enable) return;
				await api.addFlowGroup({
					flowId,
					group: g.id,
					revision: g.revision,
					kind: matcher,
					value,
					confirmed: partial && accepted,
				});
				notifications.success(m.ip_inspect_quick_add_added({ value, dest: g.name || g.id }));
			}
			onclose();
		} catch (e) {
			const next = captureError(e);
			errorState = next;
			notifications.error(formatError(next));
		} finally {
			saving = false;
			onSaving(false);
		}
	}
</script>

<Modal
	open={true}
	title={m.ce_add()}
	onclose={() => {
		if (!saving) onclose();
	}}
	size="md"
	width="520px"
>
	<div class="flow-form">
		<strong>{sb ? 'Sing-box · ' + modeName(mode) : 'AWGM Route'}</strong>
		{#if transport}<strong>{m.ce_loop()}</strong>{/if}
		{#if sb}<small>{m.ce_order()}</small>{#if !immediate}<small>{m.ce_draft()}</small>{/if}{/if}
		{#if loading}{m.ip_inspect_quick_add_loading()}
		{:else if target}
			<label
				>{m.ip_inspect_quick_add_target_label()}
				<select
					disabled={saving}
					value={target.id}
					onchange={(e) => {
						confirmed = false;
						partial = false;
						accepted = false;
						kind = e.currentTarget.value;
						dest = '';
						out = '';
					}}
				>
					{#each targets as t}<option value={t.id}>{t.label} · {t.value}</option>{/each}
				</select></label
			>
			{#if target.id === 'prefix'}<small>{m.co_cidr()}</small>{/if}
			<label
				>{sb ? m.ce_rule() : m.rx_group()}
				<select
					disabled={saving}
					bind:value={dest}
					onchange={() => {
						confirmed = false;
						partial = false;
						accepted = false;
					}}
				>
					<option value="">—</option>
					{#if sb && options}
						{#if options.first <= options.end}<option value="new">{m.ce_new()}</option>{/if}
						{#each options.rules.filter((r) => r.kind === matcher) as r}<option value={String(r.index)}
								>#{r.index + 1} · {r.sample} → {r.outbound}</option
							>{/each}
					{:else}
						{#each compatible as g}<option value={g.id} disabled={!g.enable}
								>{g.name || g.id} · {g.interface}
								{g.enable ? '' : m.ce_off()}
								{g.limited ? m.ce_limited() : ''}</option
							>{/each}
					{/if}
				</select></label
			>
			{#if !sb && !compatible.length}<small>{m.ip_inspect_quick_add_empty()}</small>{/if}
			{#if sb && options && dest === 'new'}
				<label
					>{m.ce_out()}<select
						disabled={saving}
						bind:value={out}
						onchange={() => {
							confirmed = false;
							partial = false;
							accepted = false;
						}}
						><option value="">—</option>{#each options.outbounds as o}<option value={o}>{o}</option>{/each}</select
					></label
				>
				<label
					>{m.ce_pos()} ({options.first + 1}–{options.end + 1})<input
						disabled={saving}
						type="number"
						min={options.first + 1}
						max={options.end + 1}
						value={position + 1}
						oninput={(e) => {
							confirmed = false;
							partial = false;
							accepted = false;
							position = e.currentTarget.valueAsNumber - 1;
						}}
					/></label
				>
			{/if}
			{#if immediate && matcher === 'cidr'}<small>{m.ce_ipwarn()}</small>{/if}
			{#if immediate && dest}<label style="display:flex"
					><input style="width:auto" type="checkbox" disabled={saving} bind:checked={confirmed} />{m.ce_live()}</label
				>{/if}
		{:else}{m.ce_un()}{/if}
		{#if partial}<label><input type="checkbox" bind:checked={accepted} disabled={saving} />{m.cx_overlap()}</label>{/if}
		{#if disabled}<small>{m.cx_readonly()}</small>{/if}
		<small>{m.cx_scope()}</small>
		{#if errorText}<span role="alert">{errorText}</span>{/if}
	</div>
	{#snippet actions()}
		<Button variant="ghost" size="sm" disabled={saving} onclick={onclose}>{m.common_cancel()}</Button>
		<Button
			size="sm"
			disabled={disabled ||
				staleEdit ||
				(partial && !accepted) ||
				saving ||
				(immediate && !confirmed) ||
				loading ||
				!target ||
				!dest ||
				(sb &&
					dest === 'new' &&
					(!out || !Number.isInteger(position) || !options || position < options.first || position > options.end))}
			onclick={submit}>{m.ip_inspect_quick_add_submit()}</Button
		>
	{/snippet}
</Modal>

<style>
	.flow-form,
	label {
		display: grid;
		gap: 8px;
		min-width: 0;
	}
	.flow-form {
		gap: 14px;
		overflow-wrap: anywhere;
	}
	select,
	input {
		width: 100%;
		max-width: 100%;
		padding: 7px;
		color: inherit;
		background: var(--bg-card, inherit);
		border: 1px solid currentColor;
		border-radius: 4px;
	}
</style>
