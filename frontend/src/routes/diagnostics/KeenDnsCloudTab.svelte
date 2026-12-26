<script lang="ts">
	import { onMount } from 'svelte';
	import { m } from '$lib/i18n';
	import { api, type KeenDnsCloudData } from '$lib/api/client';
	import { Card, Dropdown, Toggle } from '$lib/components/ui';
	import { onResourceInvalidated } from '$lib/stores/storeRegistry';
	import { notifications } from '$lib/stores/notifications';
	import { formatTime } from '$lib/utils/format';

	let data = $state<KeenDnsCloudData | null>(null);
	let saving = $state(false);
	let iface = $state('');

	async function load() {
		try {
			data = await api.keenDnsCloud();
			iface = data.interface || iface;
		} catch (e) {
			notifications.error((e as Error).message);
		}
	}

	async function save(enabled: boolean, next: string) {
		if (enabled && !next) {
			notifications.warning(m.keendns_cloud_pick_first());
			return;
		}
		saving = true;
		try {
			data = await api.keenDnsCloudSave(enabled, next);
			iface = data.interface || next;
			if (enabled) notifications.info(m.keendns_cloud_reconnect_hint());
		} catch (e) {
			notifications.error((e as Error).message);
			await load();
		} finally {
			saving = false;
		}
	}

	const options = $derived.by(() => {
		const list = (data?.candidates ?? []).map((c) => ({
			value: c.iface,
			label: c.label,
			description: c.up ? c.iface : `${c.iface} · ${m.keendns_cloud_iface_down()}`,
		}));
		// Выход sing-box/AWGM Route пропадает из списка, пока движок стоит.
		if (iface && !list.some((o) => o.value === iface)) {
			list.push({ value: iface, label: iface, description: m.keendns_cloud_iface_down() });
		}
		return list;
	});

	const stateText = $derived.by(() => {
		const s = data?.status;
		if (!data?.enabled || !s?.enabled) return m.keendns_cloud_state_off();
		return s.active ? m.keendns_cloud_state_active() : m.keendns_cloud_state_fallback();
	});

	onMount(() => {
		void load();
		return onResourceInvalidated('keendnsCloud', () => void load());
	});
</script>

<Card>
	<div class="kd">
		<div class="kd-head">
			<div>
				<h3>{m.keendns_cloud_title()}</h3>
				<p class="form-hint">{m.keendns_cloud_hint()}</p>
			</div>
			<Toggle
				checked={data?.enabled ?? false}
				controlled
				loading={saving}
				disabled={!data}
				ariaLabel={m.keendns_cloud_title()}
				onchange={(on) => void save(on, iface)}
			/>
		</div>

		<Dropdown
			label={m.keendns_cloud_iface_label()}
			placeholder={m.keendns_cloud_iface_placeholder()}
			value={iface}
			{options}
			disabled={saving || !data}
			fullWidth
			onchange={(v) => {
				if (data?.enabled) void save(true, v);
				else iface = v;
			}}
		/>

		{#if data}
			<dl class="kd-status">
				<dt>{m.keendns_cloud_state()}</dt>
				<dd>{stateText}</dd>
				{#if data.status.enabled}
					<dt>{m.keendns_cloud_addresses()}</dt>
					<dd>{data.status.addresses}</dd>
					{#if data.status.updatedAt}
						<dt>{m.keendns_cloud_updated()}</dt>
						<dd>{formatTime(new Date(data.status.updatedAt * 1000).toISOString())}</dd>
					{/if}
				{/if}
				{#if data.status.error}
					<dt>{m.keendns_cloud_error()}</dt>
					<dd class="kd-error">{data.status.error}</dd>
				{/if}
			</dl>
			<p class="form-hint">{m.keendns_cloud_fallback_note()}</p>
		{/if}
	</div>
</Card>

<style>
	.kd {
		display: flex;
		flex-direction: column;
		gap: 1rem;
	}
	.kd-head {
		display: flex;
		justify-content: space-between;
		align-items: flex-start;
		gap: 1rem;
	}
	.kd-head h3 {
		margin: 0 0 0.25rem;
		font-size: 1rem;
	}
	.kd-status {
		display: grid;
		grid-template-columns: max-content 1fr;
		gap: 0.25rem 1rem;
		margin: 0;
	}
	.kd-status dt {
		color: var(--color-text-muted);
	}
	.kd-status dd {
		margin: 0;
	}
	.kd-error {
		color: var(--color-error);
		word-break: break-word;
	}
</style>
