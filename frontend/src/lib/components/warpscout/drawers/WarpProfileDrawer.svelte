<script lang="ts">
	import { untrack } from 'svelte';
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Badge, Button, ConfirmModal } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type { WarpProfile } from '$lib/types/warpscout';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import WarpProfileEditor from '../WarpProfileEditor.svelte';
	import WarpProfileStatsPanel from '../WarpProfileStats.svelte';
	import {
		countryFlag,
		formatTime,
		humanizeSwapReason,
		newProfile,
		parseGoTime,
		profileStatePlate,
		sanitizeConfig,
		sectionEqual,
		warpErrorMessage,
	} from '../warpscoutUi';
	import WarpDrawerShell from './WarpDrawerShell.svelte';

	interface Props {
		st: FreeVpnState;
		/** Профиль из сохранённой конфигурации; нет — новый. */
		profileId: string | null;
		onclose: () => void;
	}

	let { st, profileId, onclose }: Props = $props();

	// Окно монтируется при открытии: черновик — копия сохранённого на этот момент.
	// Обновления (SSE, опрос) поля не трогают; показатели ниже — живые.
	const initial: WarpProfile = untrack(() => {
		const saved = st.ws!.config.profiles;
		const found = saved.find((p) => p.id === profileId);
		return found ? $state.snapshot(found) : newProfile(saved.length + 1);
	});
	const isNew = untrack(() => !st.ws!.config.profiles.some((p) => p.id === profileId));
	let draft = $state<WarpProfile>(structuredClone(initial));
	let missingTarget = $state(false);
	let askResetStats = $state(false);
	let resettingStats = $state(false);

	const config = $derived(st.ws!.config);
	// Сравнение через sectionEqual: пустые списки фильтров и null — одно и то же.
	const dirty = $derived(
		!sectionEqual({ ...config, profiles: [draft] }, { ...config, profiles: [initial] }, 'profiles'),
	);
	const stats = $derived(st.ws?.stats?.find((s) => s.profileId === draft.id));

	// Живое состояние — по сохранённому профилю, а не по черновику.
	const savedProfile = $derived(config.profiles.find((p) => p.id === initial.id));
	const watch = $derived(st.ws?.watch?.find((w) => w.profileId === initial.id));
	const plate = $derived(profileStatePlate(savedProfile?.enabled ?? false, watch?.state));
	const trace = $derived(savedProfile?.enabled ? watch?.trace : undefined);
	const liveTarget = $derived(
		st.targets.find((t) => t.mode === savedProfile?.targetMode && t.id === savedProfile?.targetId),
	);
	const endpoint = $derived(watch?.endpoint || liveTarget?.endpoint || stats?.currentEndpoint || '');
	const pauseUntil = $derived(
		(parseGoTime(watch?.nextSwapAfter)?.getTime() ?? 0) > Date.now() ? watch?.nextSwapAfter : undefined,
	);
	const facts = $derived(
		[
			watch && watch.fails > 0 ? m.warpscout_sum_fails({ n: watch.fails }) : '',
			pauseUntil ? m.warpscout_sum_cooldown_until({ time: formatTime(pauseUntil) }) : '',
			parseGoTime(watch?.lastCheck) ? m.warpscout_sum_checked_at({ time: formatTime(watch?.lastCheck) }) : '',
		].filter(Boolean),
	);

	async function save(): Promise<void> {
		if (!draft.targetId) {
			missingTarget = true;
			return;
		}
		const saved = $state.snapshot(config);
		const edited = $state.snapshot(draft);
		const stored = saved.profiles.find((p) => p.id === edited.id);
		if (!isNew && !stored) {
			// Профиль удалили, пока окно было открыто: не воскрешать его молча.
			notifications.error(m.freevpn_profile_gone());
			return;
		}
		// Включённость правит таблица, а не окно: берём сохранённую.
		if (stored) edited.enabled = stored.enabled;
		const profiles = isNew
			? [...saved.profiles, edited]
			: saved.profiles.map((p) => (p.id === edited.id ? edited : p));
		const next = sanitizeConfig({ ...saved, profiles });
		const ok = await st.saveConfig({
			profiles: next.profiles,
			profileMode: next.profileMode,
			activeProfileId: next.activeProfileId,
		});
		if (ok) {
			notifications.success(m.warpscout_autopilot_saved());
			onclose();
		}
	}

	async function resetStats(): Promise<void> {
		resettingStats = true;
		try {
			await api.warpscoutResetStats(draft.id);
			notifications.success(m.warpscout_stats_reset_ok());
			await st.reload();
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			resettingStats = false;
			askResetStats = false;
		}
	}
</script>

<WarpDrawerShell
	title={isNew ? m.freevpn_profile_new_title() : m.freevpn_profile_title()}
	description={m.freevpn_drawer_desc_profile()}
	{dirty}
	locked={st.saving || askResetStats}
	{onclose}
>
	<div class="profile-drawer">
		<WarpProfileEditor bind:profile={draft} targets={st.targets} idPrefix="profile-drawer" />
		{#if missingTarget && !draft.targetId}
			<p class="field-error" role="alert">{m.freevpn_profile_pick_tunnel()}</p>
		{/if}
		{#if !isNew}
			<div class="live">
				<div class="live-head">
					<span class="live-title">{m.freevpn_col_state()}</span>
					<Badge state={plate.plate}>{plate.label}</Badge>
				</div>
				{#if savedProfile?.enabled && watch?.message}
					<p class="live-msg">{humanizeSwapReason(watch.message)}</p>
				{/if}
				{#if endpoint}
					<p class="live-node">
						<span class="mono">{endpoint}</span>
						{#if trace}
							<span class="muted">
								{#if trace.loc}· {countryFlag(trace.loc)} {trace.loc}{/if}
								{#if trace.colo}· {trace.colo}{/if}
								{#if trace.warp}· warp={trace.warp}{/if}
								{#if trace.latencyMs > 0}· {m.warpscout_ms({ ms: trace.latencyMs })}{/if}
							</span>
						{/if}
					</p>
				{/if}
				{#if facts.length > 0}
					<p class="muted">{facts.join(' · ')}</p>
				{/if}
			</div>
			<WarpProfileStatsPanel
				{stats}
				checkIntervalSec={draft.checkIntervalSec}
				onreset={() => (askResetStats = true)}
			/>
		{/if}
	</div>
	{#snippet actions(cancel)}
		<Button variant="ghost" disabled={st.saving} onclick={cancel}>{m.common_cancel()}</Button>
		<Button variant="primary" loading={st.saving} disabled={!dirty && !isNew} onclick={save}>
			{m.common_save()}
		</Button>
	{/snippet}
</WarpDrawerShell>

<ConfirmModal
	open={askResetStats}
	title={m.warpscout_confirm_reset_stats_title()}
	message={m.warpscout_confirm_reset_stats_msg({ name: initial.name })}
	secondary={m.warpscout_confirm_reset_stats_sec()}
	confirmLabel={m.warpscout_reset_btn()}
	variant="danger"
	busy={resettingStats}
	onConfirm={resetStats}
	onClose={() => (askResetStats = false)}
/>

<style>
	.profile-drawer {
		display: flex;
		flex-direction: column;
		gap: 0.75rem;
	}
	.live {
		display: flex;
		flex-direction: column;
		gap: 4px;
		font-size: 13px;
	}
	.live p {
		margin: 0;
	}
	.live-head {
		display: flex;
		align-items: center;
		gap: 8px;
	}
	.live-title {
		font-weight: 500;
		color: var(--color-text-primary);
	}
	.live-msg {
		color: var(--color-warning);
	}
	.live-node {
		display: flex;
		flex-wrap: wrap;
		gap: 4px 6px;
		overflow-wrap: anywhere;
	}
	.mono {
		font-family: var(--font-mono);
	}
	.muted {
		color: var(--color-text-muted);
	}
	.field-error {
		margin: 0;
		font-size: 0.78rem;
		color: var(--color-error);
	}
</style>
