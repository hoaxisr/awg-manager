<script lang="ts">
	import { untrack } from 'svelte';
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Button, ConfirmModal } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type { WarpProfile } from '$lib/types/warpscout';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import WarpProfileEditor from '../WarpProfileEditor.svelte';
	import WarpProfileStatsPanel from '../WarpProfileStats.svelte';
	import { newProfile, sanitizeConfig, sectionEqual, warpErrorMessage } from '../warpscoutUi';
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

	async function save(): Promise<void> {
		if (!draft.targetId) {
			missingTarget = true;
			return;
		}
		const saved = $state.snapshot(config);
		const edited = $state.snapshot(draft);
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
	.field-error {
		margin: 0;
		font-size: 0.78rem;
		color: var(--color-error);
	}
</style>
