<!-- «Другие туннели WARP»: их сервер страница не меняет, пока человек не включит это сам. -->
<script lang="ts">
	import { ApiError } from '$lib/api/core';
	import { Button, ConfirmModal } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { notifications } from '$lib/stores/notifications';
	import { ensureAccount } from './accountApi';
	import { adopt } from './adoptApi';
	import type { TunnelTarget } from './api';
	import { notifyFailed } from './controls.svelte';
	import { errorText } from './errors';
	import { foreignWarp } from './rows';
	import type { FreeVpnState } from './state.svelte';
	import StateNotice from './StateNotice.svelte';

	interface Props {
		st: FreeVpnState;
		/** Открыта страница одного подключения: списка на ней нет, но ход включения не теряется. */
		hidden: boolean;
	}

	let { st, hidden }: Props = $props();

	let asking = $state.raw<TunnelTarget | null>(null);
	/** Туннель, включение которого идёт: ответ может занять десятки секунд. */
	let enabling = $state('');
	/** Принятые, которым искать нечем: id → код причины. Состояние модуля этого не хранит. */
	let keyless = $state.raw<Record<string, string>>({});

	const list = $derived(foreignWarp(st.targets));
	const waiting = $derived(st.targets.filter((t) => t.adopted && keyless[t.id]));

	async function enable(id: string): Promise<void> {
		asking = null;
		enabling = id;
		try {
			await ensureAccount(st);
			const { keyError } = await adopt(id);
			keyless = { ...keyless, [id]: keyError?.code ?? '' };
		} catch (e) {
			const held = e instanceof ApiError && e.code === 'freevpn.conflict' && (e.details as { holder?: string } | undefined)?.holder;
			if (held) notifications.error(m.m_freevpn_adopt_held());
			else notifyFailed(e);
		}
		// Отказ с неизвестным исходом тоже мог принять туннель.
		await st.reloadTunnels();
		await st.reload();
		enabling = '';
	}
</script>

{#if !hidden && st.data}
	{#each waiting as t (t.id)}
		<div class="waiting">
			<StateNotice tone="warn" alert text={m.m_freevpn_adopt_no_key_later({ reason: errorText(keyless[t.id]) })}>
				{m.m_freevpn_adopt_no_key({ name: t.name })}
				{#snippet action()}
					<Button variant="link" disabled={enabling !== ''} onclick={() => enable(t.id)}>{m.common_retry()}</Button>
				{/snippet}
			</StateNotice>
		</div>
	{/each}
	{#if list.length > 0}
		<section class="kv-section">
			<h2 class="kv-title">{m.m_freevpn_foreign_title()}</h2>
			<p class="kv-desc">{m.m_freevpn_foreign_hint()}</p>
			<table class="kv-table" aria-label={m.m_freevpn_foreign_title()}>
				<tbody>
					{#each list as t (t.id)}
						<tr>
							<td class="name">{t.name}<small class="kv-muted">{t.endpoint}</small></td>
							<td class="kv-act">
								<Button variant="link" disabled={enabling !== ''} onclick={() => (asking = t)}>
									{enabling === t.id ? m.m_freevpn_adopting() : m.m_freevpn_adopt()}
								</Button>
							</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</section>
	{/if}
{/if}

<ConfirmModal
	open={asking !== null}
	title={m.m_freevpn_adopt_title({ name: asking?.name ?? '' })}
	message=""
	confirmLabel={m.m_freevpn_adopt_confirm()}
	variant="primary"
	onConfirm={() => {
		if (asking) void enable(asking.id);
	}}
	onClose={() => (asking = null)}
>
	<ul>
		<li>{m.m_freevpn_adopt_search()}</li>
		<li>{m.m_freevpn_adopt_keeps()}</li>
		<li>{m.m_freevpn_adopt_mask()}</li>
		<li>{m.m_freevpn_adopt_undo()}</li>
	</ul>
</ConfirmModal>

<style>
	.waiting {
		margin: 20px 0;
	}
	.name {
		overflow-wrap: anywhere;
	}
	small {
		display: block;
		font-size: 12px;
	}
	ul {
		margin: 0;
		padding-left: 20px;
		list-style: disc;
		line-height: 1.5;
	}
	/* Та же граница, на которой .kv-table складывается в блоки: ссылка — под именем. */
	@media (max-width: 760px) {
		tr {
			grid-template-columns: minmax(0, 1fr);
		}
		.kv-act {
			justify-self: start;
		}
	}
</style>
