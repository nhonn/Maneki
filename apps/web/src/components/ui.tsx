import { For, onSettled, Show, type Element } from 'solid-js'
import type { JSX } from '@solidjs/web'
import { fallbackSvg } from '@desktop/components/icon-fallbacks'
import { font, weights, type TextStyleName, type Weight } from '@desktop/lib/fonts'
import { tr } from '../lib/words'
import '@desktop/components/controls.css'
import '@desktop/components/overlay.css'

// The desktop app's small pieces, drawn with Solid over the same stylesheets and tokens.

export type Tone = 'text' | 'secondary' | 'tertiary' | 'danger' | 'attention' | 'accent' | 'added' | 'removed'
type Class = JSX.HTMLAttributes<HTMLElement>['class']

const STROKE: Record<Weight, number> = { light: 1.5, regular: 1.75, medium: 2, semibold: 2.25, bold: 2.5, black: 2.75 }

/** A symbol by its SF Symbols name, as the desktop app draws it on Linux and Windows. */
export function Icon(props: { name: string; size: number; weight?: Weight; color?: string }) {
  const side = () => `calc(1.2 * ${props.size}px * var(--scale))`
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 24 24"
      fill="none"
      stroke={props.color ?? 'currentColor'}
      stroke-width={STROKE[props.weight ?? 'regular']}
      stroke-linecap="round"
      stroke-linejoin="round"
      style={{ width: side(), height: side(), flex: 'none' }}
      innerHTML={fallbackSvg(props.name)}
    />
  )
}

/** A run of text in a type style and tone; `truncate` ends one line with an ellipsis, `grow` takes a stack's free space. */
export function Text(props: {
  size?: TextStyleName
  weight?: Weight
  tone?: Tone
  mono?: boolean
  block?: boolean
  truncate?: boolean
  grow?: boolean
  color?: string
  class?: Class
  title?: string
  children?: Element
}) {
  const style = (): JSX.CSSProperties => {
    const type = font(props.size ?? 'body', props.weight, props.mono)
    return {
      'font-size': props.size && String(type.fontSize),
      'font-weight': props.weight ? weights[props.weight] : props.size && String(type.fontWeight),
      'font-family': props.mono ? 'var(--mono)' : undefined,
      color: props.color ?? (props.tone && `var(--${props.tone})`),
      display: props.block ? 'block' : undefined,
      flex: props.grow ? '1' : undefined,
      'min-width': props.grow ? '0' : undefined,
    }
  }
  return <span class={[props.class, { truncate: !!props.truncate }]} style={style()} title={props.title}>{props.children}</span>
}

type StackProps = { gap?: 2 | 4 | 6 | 8 | 10 | 12 | 14 | 16 | 20 | 24 | 32; align?: string; justify?: string; grow?: boolean; class?: Class; children?: Element }

const stackStyle = (props: StackProps, align?: string): JSX.CSSProperties => ({
  gap: props.gap && `var(--space-${props.gap})`,
  'align-items': props.align ?? align,
  'justify-content': props.justify,
  flex: props.grow ? '1' : undefined,
  'min-width': props.grow ? '0' : undefined,
})

export const HStack = (props: StackProps) => <div class={['hstack', props.class]} style={stackStyle(props, 'center')}>{props.children}</div>
export const VStack = (props: StackProps) => <div class={['vstack', props.class]} style={stackStyle(props)}>{props.children}</div>

export function Button(props: { style?: 'primary' | 'secondary' | 'destructive' | 'link'; disabled?: boolean; submit?: boolean; onClick?: () => void; children: Element }) {
  return (
    <button type={props.submit ? 'submit' : 'button'} class={['styled-button', props.style ?? 'secondary']} disabled={props.disabled} onClick={() => props.onClick?.()}>
      {props.children}
    </button>
  )
}

/** A round button of only a symbol; its title names it for a pointer and a screen reader. */
export function IconButton(props: { title: string; icon: string; size?: number; disabled?: boolean; class?: Class; onClick: (event: MouseEvent) => void }) {
  const side = () => `${props.size ?? 28}px`
  return (
    <button
      type="button"
      class={['icon-button', 'web-round', props.class]}
      title={props.title}
      aria-label={props.title}
      disabled={props.disabled}
      style={{ width: side(), height: side() }}
      onClick={(e) => props.onClick(e)}
    >
      <Icon name={props.icon} size={(props.size ?? 28) * 0.46} weight="medium" />
    </button>
  )
}

export const Spinner = (props: { size?: number }) => <span class="web-spinner" role="status" style={{ width: `${props.size ?? 16}px`, height: `${props.size ?? 16}px` }} />

/** Content that folds open and shut in place. */
export const Reveal = (props: { open: boolean; children: Element }) => (
  <div class={['reveal', { shown: props.open }]} inert={!props.open}>
    <div>{props.children}</div>
  </div>
)

export function Switch(props: { label: string; on: boolean; disabled?: boolean; onChange: (on: boolean) => void }) {
  return (
    <button type="button" role="switch" class="web-switch" aria-checked={props.on ? 'true' : 'false'} disabled={props.disabled} onClick={() => props.onChange(!props.on)}>
      <Text grow>{props.label}</Text>
      <span class="web-switch-track" aria-hidden="true"><span /></span>
    </button>
  )
}

/** A native dialog over a dim: Escape and a press outside close it, the focus stays in it and goes back after. */
export function Sheet(props: { title: string; onClose: () => void; actions?: Element; children: Element }) {
  let dialog!: HTMLDialogElement
  onSettled(() => {
    dialog.showModal()
    return () => dialog.close()
  })
  return (
    <dialog
      ref={(el) => (dialog = el)}
      class="web-sheet"
      aria-label={props.title}
      onCancel={(e) => {
        e.preventDefault()
        props.onClose()
      }}
      onPointerDown={(e) => e.target === dialog && props.onClose()}
    >
      <div class="modal-content">
        <header class="modal-header">
          <Text size="title3" weight="semibold" class="modal-title">{props.title}</Text>
          <IconButton title={tr('Close')} icon="xmark" onClick={() => props.onClose()} />
        </header>
        <div class="sheet-body">{props.children}</div>
        <Show when={props.actions}><footer class="web-sheet-actions">{props.actions}</footer></Show>
      </div>
    </dialog>
  )
}

export interface MenuItem {
  title: string
  icon: string
  destructive?: boolean
  disabled?: boolean
  action: () => void
}

/** A button whose menu opens beside it (the browser's own popover: a press outside or Escape closes it). */
export function MenuButton(props: { title: string; icon: string; items: MenuItem[]; emoji?: { all: string[]; pick: (emoji: string) => void } }) {
  let button!: HTMLSpanElement
  let panel!: HTMLDivElement
  const open = () => {
    const at = button.getBoundingClientRect()
    panel.showPopover()
    const { width, height } = panel.getBoundingClientRect()
    panel.style.left = `${Math.max(8, Math.min(at.right - width, innerWidth - width - 8))}px`
    panel.style.top = `${at.bottom + height + 8 > innerHeight ? Math.max(8, at.top - height - 4) : at.bottom + 4}px`
  }
  return (
    <span ref={(el) => (button = el)} class="web-menu">
      <IconButton title={props.title} icon={props.icon} onClick={open} />
      <div ref={(el) => (panel = el)} popover="auto" role="menu" class="anchored-panel action-menu web-menu-panel">
        <Show when={props.emoji}>
          {(emoji) => (
            <div class="web-menu-emoji">
              <For each={emoji().all}>
                {(one) => (
                  <button type="button" role="menuitem" class="icon-button" aria-label={one} onClick={() => {
                    panel.hidePopover()
                    emoji().pick(one)
                  }}>{one}</button>
                )}
              </For>
            </div>
          )}
        </Show>
        <For each={props.items} keyed={false}>
          {(item) => (
            <button
              type="button"
              role="menuitem"
              class={['panel-row', { destructive: !!item().destructive }]}
              disabled={item().disabled}
              onClick={() => {
                panel.hidePopover()
                item().action()
              }}
            >
              <Icon name={item().icon} size={13} />
              <Text grow>{item().title}</Text>
            </button>
          )}
        </For>
      </div>
    </span>
  )
}

export const Field = (props: { label: string; note?: string; children: Element }) => (
  <label class="web-field">
    <Text size="caption" tone="secondary">{props.label}</Text>
    {props.children}
    <Show when={props.note}><Text size="caption" tone="tertiary">{props.note}</Text></Show>
  </label>
)
