/** Something works (breathing), or waits for the user (amber). */
export const BlobOrb = (props: { size: number; waiting?: boolean }) => (
  <span class={['web-orb', { waiting: !!props.waiting }]} aria-hidden="true" style={{ width: `${props.size * 0.6}px`, height: `${props.size * 0.6}px` }} />
)
