<!-- Первый вход: куда отправлять, что делать с найденным и «Начать поиск». -->
<script lang="ts">
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { failureText } from '$lib/utils/failure';
	import type { Request } from '$lib/utils/request.svelte';
	import type { Mode } from './api';
	import type { AutolistPage } from './state.svelte';
	import Where from './Where.svelte';
	import { exitOptions } from './words';

	/** `request` живёт дольше этого вида: правило уже поставлено, а поиск ещё включается. */
	let { page, form, request }: { page: AutolistPage; form: { mode: Mode; target: string }; request: Request } = $props();

	/** Выбирать не из чего — выбрано за человека. */
	const only = $derived.by(() => {
		const options = page.way.data ? exitOptions(page.way.data) : [];
		return options.length === 1 ? options[0].value : '';
	});
	const target = $derived(form.target || only);

	function start() {
		const { mode } = form;
		const key = target;
		void request.run(async () => {
			await page.send(key);
			await page.set({ enabled: true, mode });
		});
	}
</script>

<div class="grid">
	<Where way={page.way} {target} mode={form.mode} limit={page.state.data?.limit ?? 0} first disabled={request.busy} ontarget={(key) => (form.target = key)} onmode={(mode) => (form.mode = mode)} />
</div>
{#if request.error}<Notice tone="error">{failureText(m.m_autolist_start_failed(), request.error)}</Notice>{/if}
<div class="kv-actions go">
	<Button size="md" variant="primary" loading={request.busy} disabled={!target} onclick={start}>{m.m_autolist_start()}</Button>
	<span class="kv-muted">{m.m_autolist_start_note()}</span>
</div>

<style>
	.grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(340px, 100%), 1fr));
		align-items: start;
		gap: 12px;
		/* От плашки над ними; заголовок страницы отстоит дальше и так. */
		margin-top: 12px;
	}

	.go {
		margin-top: 18px;
	}

	@media (max-width: 760px) {
		.go > :global(.btn) {
			flex: 1 1 100%;
		}
	}
</style>
