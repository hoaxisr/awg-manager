<script lang="ts">
	// Сообщение поверх экрана, когда сеанса на нём нет (B13, B25, B29, B31). Текст экрана виден и прокручивается.
	import { m } from '$lib/i18n';
	import { Button } from '$lib/components/ui';
	import type { Phase } from './protocol';

	interface Props {
		phase: Phase;
		/** Ключ причины `lost` из `Link.reason`. */
		reason: string;
		/** На экране остался текст. */
		kept: boolean;
		onconnect: (opts: { takeover: boolean }) => void;
	}

	let { phase, reason, kept, onconnect }: Props = $props();

	const LOST: Record<string, () => string> = {
		noAnswer: m.m_terminal_lost_no_answer,
		stopping: m.m_terminal_lost_stopping,
		badMessage: m.m_terminal_lost_bad_message,
		inputTooBig: m.m_terminal_lost_input_too_big,
		notStarted: m.m_terminal_lost_not_started,
	};

	const keptText = $derived(kept ? m.m_terminal_text_kept() : '');
	const view = $derived.by(() => {
		switch (phase) {
			case 'lost':
				return {
					title: m.m_terminal_lost_title(),
					text: (LOST[reason] ?? m.m_terminal_lost_other)(),
					note: keptText,
					action: m.m_terminal_connect(),
				};
			case 'elsewhere':
				return {
					title: m.m_terminal_elsewhere_title(),
					text: m.m_terminal_elsewhere_text(),
					note: m.m_terminal_elsewhere_note(),
					action: m.m_terminal_elsewhere_action(),
					takeover: true,
				};
			case 'taken':
				return {
					title: m.m_terminal_taken_title(),
					text: m.m_terminal_taken_text(),
					action: m.m_terminal_taken_action(),
					takeover: true,
				};
			case 'closed':
			case 'ended':
				return { title: m.m_terminal_state_ended(), text: keptText, action: m.m_terminal_new_session() };
			case 'noLogin':
				return { title: m.m_terminal_no_login_title(), text: m.m_terminal_no_login_text(), action: m.common_retry() };
			default:
				return null;
		}
	});
</script>

{#if view}
	<div class="notice">
		<div class="message" role="alert">
			<strong>{view.title}</strong>
			{#if view.text}
				<p>
					{view.text}
					{#if view.note}<br />{view.note}{/if}
				</p>
			{/if}
			<Button variant="primary" size="md" onclick={() => onconnect({ takeover: view.takeover ?? false })}>
				{view.action}
			</Button>
		</div>
	</div>
{/if}

<style>
	.notice {
		position: absolute;
		inset: 0;
		display: flex;
		align-items: center;
		justify-content: center;
		padding: 12px;
		/* Вокруг сообщения экран прокручивается и выделяется. */
		pointer-events: none;
	}

	.message {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 10px;
		max-width: 340px;
		max-height: 100%;
		padding: 16px 20px;
		overflow-y: auto;
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		background: var(--color-bg-secondary);
		box-shadow: 0 8px 24px rgb(0 0 0 / 50%);
		font-size: 13px;
		line-height: 1.45;
		text-align: center;
		pointer-events: auto;
	}

	strong {
		font-size: 14px;
		font-weight: 600;
	}

	p {
		margin: 0;
		color: var(--color-text-muted);
	}
</style>
