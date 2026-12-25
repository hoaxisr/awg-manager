<!-- Компонента 3.0 на роутере нет или он не запущен: плашка вместо страницы. Установки и запуска здесь нет. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { Button } from '$lib/components/ui';

	interface Props {
		kind: 'absent' | 'stopped';
		/** Название компонента. */
		title: string;
		/** Состояние из ответа ядра (`details.state`), когда компонент не запущен. */
		state?: string;
		/** Обещание держит кнопку занятой, пока запрос не закончится. */
		onretry: () => unknown;
	}

	let { kind, title, state: moduleState = '', onretry }: Props = $props();

	const STATES: Record<string, (v: { title: string }) => string> = {
		starting: m.module_down_starting,
		waiting: m.module_down_waiting,
		failed: m.module_down_failed,
		outdated: m.module_down_outdated,
		// Для ядра он работает, а ответа нет.
		running: m.module_down_silent,
	};
	const text = $derived(kind === 'absent' ? m.module_down_absent : (STATES[moduleState] ?? m.module_down_stopped));

	let retrying = $state(false);

	async function retry(): Promise<void> {
		retrying = true;
		try {
			await onretry();
		} finally {
			retrying = false;
		}
	}
</script>

<div class="kv-plate" role="alert">
	<b>{text({ title })}</b>
	<div class="kv-actions">
		<Button size="md" loading={retrying} onclick={retry}>{m.module_down_retry()}</Button>
	</div>
</div>
