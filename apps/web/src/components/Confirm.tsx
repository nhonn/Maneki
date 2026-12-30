import type { Element } from 'solid-js'
import { tr } from '../lib/words'
import { Button, Sheet, Text } from './ui'

export function Confirm(props: { title: string; action: string; close: () => void; run: () => void; children: Element }) {
  return (
    <Sheet
      title={props.title}
      onClose={() => props.close()}
      actions={
        <>
          <Button onClick={() => props.close()}>{tr('Cancel')}</Button>
          <Button style="destructive" onClick={() => {
            props.close()
            props.run()
          }}>{props.action}</Button>
        </>
      }
    >
      <Text tone="secondary">{props.children}</Text>
    </Sheet>
  )
}
