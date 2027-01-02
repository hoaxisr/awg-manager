<!-- Подробности найденного сайта: что случилось, у кого и чем кончилась проверка. -->
<script lang="ts">
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button, KvRow, SideDrawer, StatusDot } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { copyNotify } from '$lib/utils/copyNotify';
	import { formatRelativeTime, formatWhen } from '$lib/utils/format';
	import { siteText } from '$lib/utils/hostName';
	import { serverNow } from '$lib/utils/serverClock';
	import type { Site } from './api';
	import { causeText, deviceText, secondsText } from './words';

	interface Props {
		site: Site;
		/** Выход внутри фразы и подписью строки. */
		exit: string;
		column: string;
		busy: boolean;
		error: string | null;
		onact: (kind: 'add' | 'hide') => void;
		onclose: () => void;
	}

	let { site, exit, column, busy, error, onact, onclose }: Props = $props();

	const name = $derived(siteText(site.domain));
</script>

<SideDrawer open title={m.m_autolist_found_site()} onClose={onclose}>
	<div class="kv-section">
		<KvRow label={m.m_autolist_domain()}>
			<span class="dom">{name}{#if name !== site.domain}<small class="kv-note">{site.domain}</small>{/if}</span>
			<Button variant="link" onclick={() => void copyNotify(site.domain)}>{m.common_copy()}</Button>
		</KvRow>
		<KvRow label={m.m_autolist_what()} value={causeText(site)} />
		<KvRow label={m.m_autolist_devices()} value={site.devices.map(deviceText).join(', ')} />
		<KvRow label={m.m_autolist_times()} value={String(site.times)} />
		<KvRow label={m.m_autolist_first_time()} value={formatWhen(site.first, serverNow())} />
		<KvRow label={m.m_autolist_last_time()} value={formatRelativeTime(new Date(site.last * 1000), serverNow())} />
	</div>
	<h3 class="kv-sub-title">{m.m_autolist_check()}</h3>
	<div class="kv-section checks">
		<KvRow label={m.common_address()}><span class="kv-mono">{site.address}</span></KvRow>
		<KvRow label={m.m_autolist_directly()}><StatusDot variant="error" />{m.m_autolist_did_not_open_wan()}</KvRow>
		<KvRow label={column}><StatusDot variant="success" />{m.m_autolist_opened_in({ time: secondsText(site.exitMs) })}</KvRow>
	</div>
	<p class="kv-desc with">{m.m_autolist_with_subdomains({ exit, site: name, sub: `img.${name}` })}</p>
	{#if error}<Notice tone="error">{error}</Notice>{/if}
	<div class="kv-links">
		<Button variant="link" disabled={busy} onclick={() => onact('add')}>{m.common_add()}</Button>
		<Button variant="link" disabled={busy} onclick={() => onact('hide')}>{m.common_hide()}</Button>
	</div>
</SideDrawer>

<style>
	.dom {
		overflow-wrap: anywhere;
	}

	.checks {
		margin-top: 6px;
	}

	.with {
		margin-top: 16px;
	}

	.kv-section :global(.kv-row) {
		align-items: baseline;
		min-height: 0;
		padding-block: 7px;
	}

	.checks :global(.kv-value) {
		flex-wrap: nowrap;
	}

	.checks :global(.kv-value > *) {
		flex: none;
	}
</style>
