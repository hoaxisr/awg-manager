<script lang="ts">
	/**
	 * Индикатор сохранения конфигурации РОУТЕРА (не нашей).
	 *
	 * Всё, что панель меняет через RCI — интерфейсы, маршруты, политики, ACL —
	 * попадает в running-config роутера, то есть живёт в памяти до перезагрузки.
	 * Чтобы правки пережили ребут, роутеру надо отдельно сказать
	 * `system configuration save`; это делает SaveCoordinator с дебаунсом.
	 *
	 * Без индикатора отказ записи невидим: пользователь настроил, всё работает,
	 * он перезагружает роутер — и настроек нет. Выглядит как «панель врёт».
	 *
	 * Состояния приходят с бэкенда как есть (internal/ndms/command/status.go):
	 * idle | pending | saving | error | failed.
	 */
	import { onMount } from 'svelte';
	import { StatusDot, type StatusDotVariant } from '$lib/components/ui';
	import { saveStatus } from '$lib/stores/saveStatus';
	import { failure } from '$lib/utils/failure';
	import { formatRelativeTime } from '$lib/utils/format';
	import { m } from '$lib/i18n';

	// Подписка нужна не только ради значения: именно она включает стор в
	// реестре — без подписчика createPollingStore не делает даже первой
	// выборки, и событие от координатора уходило бы в никуда.
	// Имя НЕ `state`: в разметке `$state` читается как обращение к стору
	// (и как руна), svelte-check это отвергает.
	const saveState = $derived($saveStatus.data?.state ?? 'idle');
	const pending = $derived($saveStatus.data?.pendingCount ?? 0);
	const lastError = $derived($saveStatus.data?.lastError ?? '');
	const lastSaveAt = $derived($saveStatus.data?.lastSaveAt ?? '');

	// «Всё сохранено» — состояние покоя, и подсвечивать его нечем: зелёная
	// точка в шапке постоянно горела бы ни о чём. Показываем ТОЛЬКО когда есть
	// что сказать.
	const visible = $derived(saveState !== 'idle');

	const variant = $derived<StatusDotVariant>(
		saveState === 'failed' ? 'error'
			: saveState === 'error' ? 'warning'
			: saveState === 'saving' ? 'info'
			: 'warning', // pending
	);

	const label = $derived(
		saveState === 'saving' ? m.save_led_saving()
			: saveState === 'pending'
				? pending > 0 ? m.save_led_pending_count({ count: pending }) : m.save_led_pending()
			: saveState === 'error' ? m.save_led_error()
			: saveState === 'failed' ? m.save_led_failed()
			: '',
	);

	// Что это значит и что делать. Кнопки «Сохранить сейчас» нет: ручки для неё
	// бэкенд не отдаёт (SaveCoordinator.Flush наружу не выведен).
	const meaning = $derived(
		saveState === 'saving' ? m.save_led_saving_desc()
			: saveState === 'error' ? m.save_led_error_desc()
			: saveState === 'failed' ? m.save_led_failed_desc()
			: m.save_led_pending_desc(),
	);
	const reason = $derived(lastError ? failure(new Error(lastError)) : null);

	let mounted = $state(false);
	onMount(() => {
		mounted = true;
	});
</script>

{#if mounted && visible}
	<button type="button" class="save-led" aria-label={label} popovertarget="save-led-info">
		<StatusDot {variant} size="sm" pulse={saveState === 'saving'} />
	</button>
	<div id="save-led-info" class="save-led-info" popover="auto" role="dialog" aria-labelledby="save-led-title">
		<b id="save-led-title">{label}</b>
		<p>{meaning}</p>
		{#if reason}
			<p>{m.save_led_last_error({ error: reason.reason })}</p>
			{#if reason.details}
				<details>
					<summary>{m.failure_details()}</summary>
					{reason.details}
				</details>
			{/if}
		{/if}
		{#if lastSaveAt}
			<p class="save-led-last">{m.save_led_last_save({ time: formatRelativeTime(lastSaveAt) })}</p>
		{/if}
	</div>
{/if}

<style>
	.save-led {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 28px;
		height: 28px;
		padding: 0;
		border: none;
		border-radius: var(--radius);
		background: none;
		cursor: pointer;
	}

	@media (pointer: coarse) {
		.save-led {
			width: 40px;
			height: 40px;
		}
	}

	.save-led:hover {
		background: var(--color-bg-hover);
	}

	.save-led-info {
		position: fixed;
		inset: calc(var(--app-header-height) + 4px) 16px auto auto;
		width: min(340px, calc(100vw - 32px));
		margin: 0;
		padding: 14px 16px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		background: var(--color-bg-secondary);
		box-shadow: var(--shadow);
		color: var(--color-text-primary);
		font-size: 13px;
		line-height: 1.45;
	}

	/* Браузер без popover показывал бы окошко всегда: открываем его наведением и фокусом. */
	@supports not selector(:popover-open) {
		.save-led-info {
			display: none;
		}

		.save-led:hover + .save-led-info,
		.save-led:focus + .save-led-info,
		.save-led-info:hover {
			display: block;
		}
	}

	.save-led-info p {
		margin: 8px 0 0;
	}

	.save-led-info details {
		margin-top: 4px;
		color: var(--color-text-muted);
		font-size: 12px;
		overflow-wrap: anywhere;
	}

	.save-led-info summary {
		cursor: pointer;
	}

	.save-led-info .save-led-last {
		color: var(--color-text-muted);
	}
</style>
