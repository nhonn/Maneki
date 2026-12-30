import { createMemo, For, Match, Show, Switch, type Element } from 'solid-js'
import { Dynamic } from '@solidjs/web'
import { openLink } from '@desktop/store/analytics'
import { parseMarkdown, type Block } from '@desktop/views/chat/markdown-blocks'
import { parseInline, type Inline } from '@desktop/views/chat/markdown-inline'
import { isWebLink } from '@shared/links'
import '@desktop/views/chat/markdown.css'

// A message's Markdown, read by the desktop app's own parser. Text only ever becomes text nodes, never HTML.

const TAGS = { strong: 'strong', em: 'em', strike: 's' } as const

function Pieces(props: { pieces: Inline[] }): Element {
  return <For each={props.pieces} keyed={false}>{(piece) => <Piece piece={piece()} />}</For>
}

function Piece(props: { piece: Inline }): Element {
  const node = () => (typeof props.piece === 'string' ? null : props.piece)
  const link = () => {
    const at = node()
    return at?.kind === 'link' ? at : null
  }
  return (
    <Switch fallback={<>{props.piece as string}</>}>
      <Match when={node()?.kind === 'code' && node()}>{(code) => <code class="md-code-span">{(code() as { text: string }).text}</code>}</Match>
      <Match when={link()}>
        {(to) => (
          // A path or other address on the computer can't open from here: its label stays plain text.
          <Show when={isWebLink(to().url)} fallback={<span><Pieces pieces={to().children} /></span>}>
            <a
              href={to().url}
              title={to().url}
              class="md-link"
              rel="noopener noreferrer"
              onClick={(e) => {
                e.preventDefault()
                openLink(to().url, to().bare ? 'bare_url' : 'markdown')
              }}
            >
              <Pieces pieces={to().children} />
            </a>
          </Show>
        )}
      </Match>
      <Match when={node() as Extract<Inline, { kind: keyof typeof TAGS }> | null}>
        {(styled) => (
          <Dynamic component={TAGS[styled().kind]} class={styled().kind === 'strong' ? 'md-strong' : undefined}>
            <Pieces pieces={styled().children} />
          </Dynamic>
        )}
      </Match>
    </Switch>
  )
}

const Line = (props: { text: string }) => <Pieces pieces={parseInline(props.text)} />

function BlockView(props: { block: Block }): Element {
  const of = <K extends Block['kind']>(kind: K) => (props.block.kind === kind ? (props.block as Extract<Block, { kind: K }>) : null)
  const columns = (table: Extract<Block, { kind: 'table' }>) => Math.max(table.header.length, ...table.rows.map((row) => row.length))
  return (
    <Switch>
      <Match when={of('paragraph')}>{(b) => <div class="md-text md-spaced md-body"><Line text={b().text} /></div>}</Match>
      <Match when={of('heading')}>{(b) => <div class={['md-text md-spaced', `md-heading-${Math.min(b().level, 3)}`]}><Line text={b().text} /></div>}</Match>
      <Match when={of('bullet')}>
        {(b) => (
          <div class="hstack md-spaced md-body" style={{ 'align-items': 'baseline', gap: 'var(--space-6)', 'padding-left': `${b().depth * 16}px` }}>
            <span class="md-marker" style={{ color: 'var(--secondary)' }}>{b().marker}</span>
            <span class="md-text md-bullet-text"><Line text={b().text} /></span>
          </div>
        )}
      </Match>
      <Match when={of('rule')}><div class="hairline md-rule" /></Match>
      <Match when={of('quote')}>{(b) => <div class="md-text md-spaced md-body md-quote"><Line text={b().text} /></div>}</Match>
      <Match when={of('code')}>{(b) => <div class="md-code"><pre class="md-code-text">{b().text}</pre></div>}</Match>
      <Match when={of('table')}>
        {(b) => (
          <div class="md-table-scroll">
            <div class="md-table md-body" style={{ 'grid-template-columns': `repeat(${columns(b())}, max-content)` }}>
              <For each={[b().header, ...b().rows]} keyed={false}>
                {(row, r) => (
                  <>
                    <Show when={r > 0}><div class="hairline" style={{ 'grid-column': `1 / span ${columns(b())}` }} /></Show>
                    <For each={Array.from({ length: columns(b()) }, (_, i) => row()[i] ?? '')} keyed={false}>
                      {(cell) => <span class={{ 'md-strong': r === 0 }}><Line text={cell()} /></span>}
                    </For>
                  </>
                )}
              </For>
            </div>
          </div>
        )}
      </Match>
    </Switch>
  )
}

export function Markdown(props: { text: string }) {
  const blocks = createMemo(() => parseMarkdown(props.text))
  return (
    <div class="vstack markdown selectable" style={{ gap: 'var(--space-10)' }}>
      <For each={blocks()} keyed={false}>{(block) => <BlockView block={block()} />}</For>
    </div>
  )
}
