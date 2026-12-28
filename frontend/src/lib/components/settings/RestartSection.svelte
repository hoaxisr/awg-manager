<!-- Работа панели: перезапуск (R079). Конец перезапуска узнаётся по новому открытию потока событий. -->
<script lang="ts" module>
	/** Живёт дольше раздела: уход со страницы и возврат не возвращают действие раньше времени. */
	let restarting = $state(false);
</script>

<script lang="ts">
	import { ApiError } from '$lib/api/core';
	import { onStream } from '$lib/api/events';
	import { restartPanel } from '$lib/api/system';
	import { Button, ConfirmModal } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { notifications } from '$lib/stores/notifications';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { Request } from '$lib/utils/request.svelte';

	let ask = $state(false);
	const act = new Request();

	async function restart(): Promise<void> {
		if (act.busy) return;
		if (await act.run(restartPanel)) {
			restarting = true;
			const off = onStream('connected', () => {
				restarting = false;
				off();
			});
		} else if (act.error instanceof ApiError && act.error.details?.reason === 'unsupervised') {
			notifications.error(m.settings_restart_unsupervised());
		} else {
			notifyActionFailure(m.settings_restart_failed(), act.error);
		}
		ask = false;
	}
</script>

<section class="kv-section">
	<h2 class="kv-title">{m.settings_restart_title()}</h2>
	<p class="kv-desc">{m.settings_restart_desc()}</p>
	<div class="kv-actions">
		<Button size="md" variant="outline-danger" disabled={restarting || act.busy} onclick={() => (ask = true)}>
			{restarting ? m.settings_restarting() : m.settings_restart_action()}
		</Button>
	</div>
</section>

<ConfirmModal
	open={ask}
	title={m.settings_restart_confirm_title()}
	message={m.settings_restart_confirm_text()}
	confirmLabel={m.settings_restart_confirm()}
	busy={act.busy}
	onConfirm={restart}
	onClose={() => (ask = false)}
/>
