<!-- Закладка «Настройки»: правки копятся в черновике и уходят по «Сохранить». -->
<script lang="ts">
	import { untrack } from 'svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { LoadError, LoadingSpinner } from '$lib/components/layout';
	import { Button, Card, Dropdown, SaveBar } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { errorView } from './errors';
	import FineDrawer from './FineDrawer.svelte';
	import LanCard from './LanCard.svelte';
	import SettingField from './SettingField.svelte';
	import { FIELDS, periodText, type FineSet } from './settingKeys';
	import type { SettingsDraft } from './settingsDraft.svelte';

	interface Props {
		draft: SettingsDraft;
		/** Маршрутизация работает: иначе читать настройки не у кого. */
		on: boolean;
		readonly?: boolean;
		/** Идёт действие модуля. */
		busy?: boolean;
		onrestart: () => void;
	}

	let { draft, on, readonly = false, busy = false, onrestart }: Props = $props();

	$effect(() => {
		if (on) return untrack(() => draft.start());
	});

	const ADDRESS = 'app.dnsProxy.upstream.address';
	const PORT = 'app.dnsProxy.upstream.port';

	/** Выбран «Свой сервер», а значения ещё роутерские. */
	let custom = $state(false);
	let fine = $state.raw<FineSet | null>(null);

	$effect(() => {
		if (!draft.dirty) custom = false;
	});
	const ownServer = $derived(custom || draft.shown(ADDRESS) !== '127.0.0.1' || draft.shown(PORT) !== '53');

	function server(value: string) {
		custom = value === 'own';
		if (value !== 'router') return;
		draft.set(ADDRESS, '127.0.0.1');
		draft.set(PORT, '53');
	}

	const links: { set: FineSet; label: () => string }[] = [
		{ set: 'pool', label: () => m.m_firc_set_fine_pool({ pool: String(draft.value('app.addressPool.v4.pool')) }) },
		{ set: 'netfilter', label: m.m_firc_set_fine_netfilter },
		{ set: 'dns', label: m.m_firc_set_fine_dns },
		{ set: 'checks', label: m.m_firc_set_fine_checks },
		{ set: 'webui', label: () => m.m_firc_set_fine_web({ port: String(draft.value('app.httpWeb.host.port')) }) },
	];
	const fineTitle = (set: FineSet) => links.find((l) => l.set === set)!.label();

	const refusal = $derived.by(() => {
		if (draft.saveError === null) return null;
		const view = errorView(draft.saveError);
		const field = draft.refused ? FIELDS[draft.refused] : undefined;
		return view && field ? { ...view, text: m.m_firc_set_save_at({ field: field.label(), reason: view.text }) } : view;
	});
	const recheck = $derived(
		m.m_firc_set_recheck_hint({ period: periodText(Number(draft.value('app.autolist.recheckInterval'))) }),
	);
</script>

{#snippet field(key: string, hint?: string)}
	<SettingField
		{key}
		{hint}
		value={draft.shown(key)}
		disabled={readonly}
		restart={draft.classes[key] === 'restart'}
		refused={draft.refused === key}
		onchange={(v) => draft.set(key, v)}
	/>
{/snippet}

{#snippet head(title: string, desc?: string)}
	<h2 class="kv-title">{title}</h2>
	{#if desc}<p class="kv-desc">{desc}</p>{/if}
{/snippet}

{#snippet restart()}
	<Button size="md" loading={busy} disabled={busy} onclick={onrestart}>{m.m_firc_restart()}</Button>
{/snippet}

{#if !on}
	<Plate>{m.m_firc_set_off()}</Plate>
{:else}
	{#if draft.error}
		<LoadError title={m.m_firc_set_load()} error={draft.error} onretry={draft.load} />
	{/if}
	{#if !draft.res}
		{#if !draft.error}<LoadingSpinner />{/if}
	{:else}
		{#if draft.pendingRestart.length > 0}
			<div class="pending">
				<Notice tone="warn" actions={readonly ? undefined : restart}>{m.m_firc_set_need_restart()}</Notice>
			</div>
		{/if}
		<!-- Пока идёт сохранение, правки не принимаются. -->
		<div class="grid" inert={draft.saving}>
			<div class="column">
				<LanCard {draft} disabled={readonly} />
				<Card>
					{@render head(m.m_firc_set_check(), m.m_firc_set_check_desc())}
					<div class="fields">
						{@render field('app.check.url')}
						<div class="pair">
							{@render field('app.check.interval')}
							{@render field('app.check.timeout')}
						</div>
					</div>
				</Card>
				<Card>
					{@render head(m.m_firc_set_stats_title())}
					<div class="fields">
						{@render field('app.dnsProxy.disableStats')}
						{@render field('app.speedtest.host')}
						{@render field('app.speedtest.ports')}
					</div>
				</Card>
			</div>
			<div class="column">
				<Card>
					{@render head(m.m_firc_set_dns(), m.m_firc_set_dns_desc())}
					<div class="fields">
						<Dropdown
							label={m.m_firc_set_server()}
							value={ownServer ? 'own' : 'router'}
							options={[
								{ value: 'router', label: m.m_firc_set_server_router() },
								{ value: 'own', label: m.m_firc_set_server_own() },
							]}
							disabled={readonly}
							fullWidth
							onchange={server}
						/>
						{#if ownServer}
							<div class="pair">
								{@render field(ADDRESS)}
								{@render field(PORT)}
							</div>
						{/if}
						{@render field('app.dnsProxy.disableRemap53')}
						{@render field('app.dnsProxy.disableDropAAAA')}
					</div>
				</Card>
				<Card>
					{@render head(m.m_firc_set_autolist(), m.m_firc_set_autolist_desc())}
					<div class="fields">
						<div class="pair">
							{@render field('app.autolist.failThreshold')}
							{@render field('app.autolist.failTime')}
						</div>
						{@render field('app.autolist.exclude')}
						{@render field('app.autolist.recheck', recheck)}
					</div>
				</Card>
				<Card>
					{@render head(m.m_firc_set_fine(), m.m_firc_set_fine_desc())}
					<div class="links">
						{#each links as link (link.set)}
							<Button variant="link" onclick={() => (fine = link.set)}>{link.label()}</Button>
						{/each}
					</div>
				</Card>
			</div>
		</div>
		{#if !readonly}
			<SaveBar dirty={draft.dirty} saving={draft.saving} disabled={draft.conflict} onsave={() => void draft.save()} oncancel={draft.cancel}>
				{#if refusal}
					<Notice tone="error" details={refusal.details}>{refusal.text}</Notice>
				{/if}
				{#if draft.conflict}
					<Notice tone="warn">
						{m.m_firc_set_conflict()}
						{#snippet actions()}
							<Button size="md" onclick={draft.cancel}>{m.m_firc_set_conflict_take()}</Button>
							<Button size="md" onclick={draft.keep}>{m.m_firc_set_conflict_keep()}</Button>
						{/snippet}
					</Notice>
				{/if}
			</SaveBar>
		{/if}
	{/if}
	{#if fine}
		<FineDrawer {draft} set={fine} title={fineTitle(fine)} {readonly} onclose={() => (fine = null)} />
	{/if}
{/if}

<style>
	.grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(340px, 100%), 1fr));
		align-items: start;
		gap: 12px;
	}

	/* Отступы карточек — по макету: общие вдвое шире. */
	.grid :global(.card-body) {
		padding: 16px;
	}

	.column,
	.fields {
		display: grid;
		gap: 12px;
		min-width: 0;
	}

	.fields {
		gap: 16px;
		margin-top: 8px;
	}

	.pair {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(150px, 100%), 1fr));
		align-items: start;
		gap: 16px 12px;
	}

	.links {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 10px;
		margin-top: 8px;
	}

	.pending {
		margin-bottom: 12px;
	}
</style>
