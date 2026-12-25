import { AlertCircle, Check, FileText, MoreHorizontal, Plus, Redo2, Undo2 } from 'lucide-react'
import {
  type DragEvent,
  type KeyboardEvent,
  type ReactNode,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore
} from 'react'
import { useTranslation } from 'react-i18next'
import { Button } from '@/components/ui/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger
} from '@/components/ui/dropdown-menu'
import {
  type Card,
  type CardId,
  cardMatches,
  findCard,
  hasNotes,
  isDone,
  type LaneId,
  notesOf,
  subtaskList
} from '@/lib/board'
import { getBoardDocument } from '@/lib/board/board-document'
import { cn } from '@/lib/utils'
import { useEditorStore } from '@/stores/editor-store'
import { useWorkspaceStore } from '@/stores/workspace-store'

type Editing =
  /** `lane` is null on a board without lanes, which gains one. */
  | { kind: 'new'; lane: LaneId | null; at: number }
  | { kind: 'card'; card: CardId }
  /** `lane` is null for a lane being added. */
  | { kind: 'lane'; lane: LaneId | null }

interface CardChange {
  text?: string
  notes?: string
}

const fieldClass =
  'w-full rounded border border-primary/60 bg-background px-1.5 py-1 text-sm outline-none'

const revealClass =
  'opacity-100 transition-opacity pointer-fine:opacity-0 pointer-fine:group-hover:opacity-100 focus-visible:opacity-100 data-[state=open]:opacity-100'

function focusOnMount(element: HTMLElement | null): void {
  element?.focus()
}

/** Enter and Escape belong to the input method while it is composing. */
function isComposing(event: KeyboardEvent): boolean {
  return event.nativeEvent.isComposing || event.keyCode === 229
}

interface BoardPanelProps {
  filePath: string
  isVisible: boolean
}

/**
 * A Markdown task file shown as lanes of cards. Arrows select, Alt+arrows move
 * the card, Space ticks it, Enter edits, N adds below, Backspace deletes and
 * Cmd/Ctrl+Z undoes.
 */
export function BoardPanel({ filePath, isVisible }: BoardPanelProps): React.JSX.Element {
  const { t } = useTranslation('workspace')
  const { t: tSettings } = useTranslation('settings')
  const doc = useMemo(() => getBoardDocument(filePath), [filePath])
  const { board, phase, error, canUndo, canRedo } = useSyncExternalStore(
    doc.subscribe,
    doc.getState
  )
  const content = useEditorStore((state) => state.openFiles.get(filePath)?.content)
  const [selected, setSelected] = useState<CardId | null>(null)
  const [editing, setEditing] = useState<Editing | null>(null)
  const [query, setQuery] = useState('')
  const [dropTarget, setDropTarget] = useState<{ lane: number; at: number } | null>(null)
  const draggedCard = useRef<CardId | null>(null)
  const rootRef = useRef<HTMLDivElement>(null)
  const domId = useId()
  const cardDomId = (card: CardId): string => `${domId}-card-${card}`

  useEffect(() => {
    if (isVisible) void doc.load()
  }, [doc, isVisible])

  useEffect(() => {
    if (content !== undefined) doc.syncFromBuffer()
  }, [doc, content])

  const visiblePlace = (id: CardId): [number, number] | null => {
    const place = findCard(board, id)
    return place && cardMatches(board.lanes[place[0]].cards[place[1]], query) ? place : null
  }
  const selection = selected === null ? null : visiblePlace(selected)
  const selectedDomId = selection ? `${domId}-card-${selected}` : null
  useEffect(() => {
    if (!selectedDomId) {
      if (selected !== null) setSelected(null)
      return
    }
    document
      .getElementById(selectedDomId)
      ?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' })
  }, [selected, selectedDomId])

  const visibleCards = (lane: number): Card[] =>
    board.lanes[lane].cards.filter((card) => cardMatches(card, query))

  const stopEditing = (byKey: boolean): void => {
    setEditing(null)
    // Keep the keyboard on the board; a click elsewhere already moved focus.
    if (byKey) rootRef.current?.focus({ preventScroll: true })
  }

  const addCard = (lane: LaneId | null, at: number, text: string | null, byKey: boolean): void => {
    const index = lane === null ? 0 : board.lanes.findIndex((entry) => entry.id === lane)
    const card = text !== null && index !== -1 ? doc.addCard(index, at, text) : null
    if (card === null) {
      stopEditing(byKey)
      return
    }
    setSelected(card)
    const place = findCard(doc.state.board, card)
    // Enter keeps adding below, so a list can be typed in one go.
    if (byKey && place) {
      setEditing({ kind: 'new', lane: doc.state.board.lanes[place[0]].id, at: place[1] + 1 })
    } else {
      stopEditing(byKey)
    }
  }

  const removeCard = (card: CardId): void => {
    const place = visiblePlace(card)
    if (!place) return
    if (selected === card) {
      const cards = visibleCards(place[0])
      const at = cards.findIndex((entry) => entry.id === card)
      setSelected((cards[at + 1] ?? cards[at - 1])?.id ?? null)
    }
    doc.remove(card)
  }

  const dropIndex = (event: DragEvent<HTMLElement>, lane: number): number => {
    const element = (event.target as HTMLElement).closest<HTMLElement>('[data-card-index]')
    if (!element) return board.lanes[lane].cards.length
    const box = element.getBoundingClientRect()
    const index = Number(element.dataset.cardIndex)
    return event.clientY < box.top + box.height / 2 ? index : index + 1
  }

  const onDragOver = (event: DragEvent<HTMLElement>, lane: number): void => {
    // Tabs and files dragged over the board belong to the pane, not to a lane.
    if (draggedCard.current === null) return
    event.preventDefault()
    event.dataTransfer.dropEffect = 'move'
    const at = dropIndex(event, lane)
    if (dropTarget?.lane !== lane || dropTarget.at !== at) setDropTarget({ lane, at })
  }

  const onDrop = (event: DragEvent<HTMLElement>, lane: number): void => {
    const card = draggedCard.current
    if (card === null) return
    event.preventDefault()
    draggedCard.current = null
    setDropTarget(null)
    const from = visiblePlace(card)
    if (!from) return
    const at = dropIndex(event, lane)
    // `move` counts the lane without the moved card.
    doc.move(card, lane, from[0] === lane && at > from[1] ? at - 1 : at)
    setSelected(card)
  }

  const onKeyDown = (event: KeyboardEvent<HTMLElement>): void => {
    const target = event.target as HTMLElement
    // React also bubbles keys from menus rendered outside this element.
    if (!event.currentTarget.contains(target) || target.closest('button, input, textarea')) return
    const mod = event.metaKey || event.ctrlKey
    if (mod) {
      if (event.key.toLowerCase() !== 'z') return
      event.preventDefault()
      if (event.shiftKey) doc.redo()
      else doc.undo()
      return
    }

    if (selected === null || !selection) {
      if (!event.key.startsWith('Arrow')) return
      event.preventDefault()
      const lane = board.lanes.findIndex((_, index) => visibleCards(index).length > 0)
      if (lane !== -1) setSelected(visibleCards(lane)[0].id)
      return
    }

    const [lane, index] = selection
    const cards = visibleCards(lane)
    const at = cards.findIndex((card) => card.id === selected)
    switch (event.key) {
      case 'ArrowUp':
      case 'ArrowDown': {
        const next = cards[event.key === 'ArrowUp' ? at - 1 : at + 1]
        if (next && event.altKey) doc.move(selected, lane, board.lanes[lane].cards.indexOf(next))
        else if (next) setSelected(next.id)
        break
      }
      case 'ArrowLeft':
      case 'ArrowRight': {
        const step = event.key === 'ArrowLeft' ? -1 : 1
        if (event.altKey) {
          const next = board.lanes[lane + step]
          if (next) doc.move(selected, lane + step, Math.min(index, next.cards.length))
          break
        }
        for (let next = lane + step; board.lanes[next]; next += step) {
          const others = visibleCards(next)
          if (others.length === 0) continue
          setSelected(others[Math.min(Math.max(at, 0), others.length - 1)].id)
          break
        }
        break
      }
      case 'Backspace':
      case 'Delete':
        removeCard(selected)
        break
      case 'Enter':
        setEditing({ kind: 'card', card: selected })
        break
      case ' ':
        doc.toggle(selected)
        break
      case 'n':
      case 'N':
        setEditing({ kind: 'new', lane: board.lanes[lane].id, at: index + 1 })
        break
      case 'Escape':
        setSelected(null)
        break
      default:
        return
    }
    event.preventDefault()
  }

  if (phase === 'failed') {
    return (
      <div
        role="alert"
        className="flex h-full w-full flex-col items-center justify-center gap-2 p-6 text-center text-sm text-muted-foreground"
      >
        <AlertCircle size={20} aria-hidden="true" />
        <p>{t('board.openFailed')}</p>
        {error && <p className="max-w-md break-words text-xs">{error}</p>}
        <Button variant="outline" size="sm" onClick={() => void doc.load()}>
          {t('board.retry')}
        </Button>
      </div>
    )
  }

  if (phase === 'loading') {
    return (
      <div className="flex h-full w-full items-center justify-center text-sm text-muted-foreground">
        {t('board.loading')}
      </div>
    )
  }

  const newCardField = (lane: LaneId | null, at: number): ReactNode => (
    <TitleField
      key={`new-${at}`}
      label={t('board.newCard')}
      onDone={(text, byKey) => addCard(lane, at, text, byKey)}
    />
  )

  return (
    <div
      ref={rootRef}
      role="application"
      aria-label={t('tabs.board')}
      aria-activedescendant={selectedDomId ?? undefined}
      tabIndex={isVisible ? 0 : -1}
      onKeyDown={onKeyDown}
      className="flex h-full w-full flex-col bg-background outline-none"
    >
      <div className="flex h-8 shrink-0 items-center gap-1 border-b border-border/70 px-2.5">
        <input
          type="search"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          placeholder={t('board.filter')}
          aria-label={t('board.filter')}
          className="h-6 w-40 min-w-0 rounded bg-secondary/50 px-2 text-xs outline-none focus-visible:ring-1 focus-visible:ring-ring"
        />
        <div className="ml-auto flex shrink-0 items-center gap-1">
          <ToolbarButton label={t('board.undo')} disabled={!canUndo} onClick={() => doc.undo()}>
            <Undo2 size={14} aria-hidden="true" />
          </ToolbarButton>
          <ToolbarButton label={t('board.redo')} disabled={!canRedo} onClick={() => doc.redo()}>
            <Redo2 size={14} aria-hidden="true" />
          </ToolbarButton>
          <ToolbarButton
            label={tSettings('editor.switchToMarkdown')}
            onClick={() => useWorkspaceStore.getState().addEditorTab(filePath)}
          >
            <FileText size={14} aria-hidden="true" />
          </ToolbarButton>
        </div>
      </div>

      <div className="flex min-h-0 flex-1 items-start gap-3 overflow-auto p-3">
        {board.lanes.map((lane, laneIndex) => {
          const title = lane.title ?? t('board.untitledLane')
          const mark = dropTarget?.lane === laneIndex ? dropTarget.at : null
          return (
            <section
              key={lane.id}
              aria-label={title}
              onDragOver={(event) => onDragOver(event, laneIndex)}
              onDragLeave={(event) => {
                if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
                  setDropTarget(null)
                }
              }}
              onDrop={(event) => onDrop(event, laneIndex)}
              className="group flex max-h-full w-64 shrink-0 flex-col rounded-lg border border-border/60 bg-sidebar/40"
            >
              <header className="flex min-h-9 items-center gap-1 px-2">
                {editing?.kind === 'lane' && editing.lane === lane.id ? (
                  <TitleField
                    initial={lane.title ?? ''}
                    label={t('board.laneTitle')}
                    onDone={(text, byKey) => {
                      if (text !== null) doc.renameLane(laneIndex, text)
                      stopEditing(byKey)
                    }}
                  />
                ) : (
                  <>
                    <h3 className="min-w-0 truncate text-xs font-semibold">{title}</h3>
                    <span className="flex-1 text-xs text-muted-foreground">
                      {lane.cards.length}
                    </span>
                    <ToolbarButton
                      label={t('board.newCard')}
                      onClick={() =>
                        setEditing({ kind: 'new', lane: lane.id, at: lane.cards.length })
                      }
                    >
                      <Plus size={14} aria-hidden="true" />
                    </ToolbarButton>
                    <ActionMenu label={t('board.laneActions')}>
                      <DropdownMenuItem
                        onSelect={() => setEditing({ kind: 'lane', lane: lane.id })}
                      >
                        {t('board.rename')}
                      </DropdownMenuItem>
                      <DropdownMenuItem
                        className="text-destructive focus:text-destructive"
                        disabled={
                          query !== '' && lane.cards.some((card) => !cardMatches(card, query))
                        }
                        onSelect={() => doc.removeLane(laneIndex)}
                      >
                        {lane.cards.length > 0
                          ? t('board.deleteLaneWithCards', { cards: lane.cards.length })
                          : t('board.deleteLane')}
                      </DropdownMenuItem>
                    </ActionMenu>
                  </>
                )}
              </header>

              <ul className="flex min-h-12 flex-col gap-1.5 overflow-y-auto px-2 pb-2">
                {lane.cards.map((card, index) => {
                  if (!cardMatches(card, query)) return null
                  const isEditing = editing?.kind === 'card' && editing.card === card.id
                  return (
                    <li
                      key={card.id}
                      id={cardDomId(card.id)}
                      data-card-index={index}
                      aria-current={selected === card.id || undefined}
                      draggable={!isEditing}
                      onDragStart={(event) => {
                        draggedCard.current = card.id
                        event.dataTransfer.effectAllowed = 'move'
                        event.dataTransfer.setData('application/x-se-board-card', String(card.id))
                      }}
                      onDragEnd={() => {
                        draggedCard.current = null
                        setDropTarget(null)
                      }}
                      onClick={() => setSelected(card.id)}
                      onDoubleClick={() => setEditing({ kind: 'card', card: card.id })}
                      className={cn(
                        'relative rounded-md border border-border/60 bg-card px-2 py-1.5 text-sm',
                        selected === card.id && 'ring-1 ring-primary',
                        mark === index &&
                          'before:absolute before:inset-x-0 before:-top-1 before:h-0.5 before:rounded before:bg-primary',
                        mark === index + 1 &&
                          index === lane.cards.length - 1 &&
                          'after:absolute after:inset-x-0 after:-bottom-1 after:h-0.5 after:rounded after:bg-primary'
                      )}
                    >
                      {isEditing ? (
                        <CardFields
                          card={card}
                          onDone={(change, byKey) => {
                            if (change) doc.editCard(card.id, change)
                            stopEditing(byKey)
                          }}
                        />
                      ) : (
                        <CardView
                          card={card}
                          lanes={board.lanes.flatMap((entry, target) =>
                            target === laneIndex
                              ? []
                              : [
                                  {
                                    id: entry.id,
                                    title: entry.title ?? t('board.untitledLane'),
                                    onSelect: () => doc.move(card.id, target, entry.cards.length)
                                  }
                                ]
                          )}
                          onToggle={() => doc.toggle(card.id)}
                          onToggleSubtask={(n) => doc.toggleSubtask(card.id, n)}
                          onEdit={() => setEditing({ kind: 'card', card: card.id })}
                          onRemove={() => removeCard(card.id)}
                        />
                      )}
                    </li>
                  )
                })}
                {editing?.kind === 'new' && editing.lane === lane.id && (
                  <li>{newCardField(lane.id, editing.at)}</li>
                )}
              </ul>
            </section>
          )
        })}

        <div className="w-64 shrink-0">
          {editing?.kind === 'lane' && editing.lane === null ? (
            <TitleField
              label={t('board.newLane')}
              onDone={(text, byKey) => {
                if (text !== null) doc.addLane(text)
                stopEditing(byKey)
              }}
            />
          ) : editing?.kind === 'new' && editing.lane === null ? (
            newCardField(null, 0)
          ) : (
            <>
              {board.lanes.length === 0 && (
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => setEditing({ kind: 'new', lane: null, at: 0 })}
                >
                  <Plus size={14} aria-hidden="true" />
                  {t('board.newCard')}
                </Button>
              )}
              <Button
                variant="ghost"
                size="sm"
                className="text-muted-foreground"
                onClick={() => setEditing({ kind: 'lane', lane: null })}
              >
                <Plus size={14} aria-hidden="true" />
                {t('board.newLane')}
              </Button>
            </>
          )}
        </div>
      </div>
    </div>
  )
}

function CardView({
  card,
  lanes,
  onToggle,
  onToggleSubtask,
  onEdit,
  onRemove
}: {
  card: Card
  lanes: Array<{ id: LaneId; title: string; onSelect: () => void }>
  onToggle: () => void
  onToggleSubtask: (n: number) => void
  onEdit: () => void
  onRemove: () => void
}): React.JSX.Element {
  const { t } = useTranslation('workspace')
  const done = isDone(card.mark)
  return (
    <>
      <div className="flex items-start gap-2">
        <TickBox
          checked={done}
          label={done ? t('board.markOpen') : t('board.markDone')}
          onToggle={onToggle}
        />
        <span
          className={cn('min-w-0 flex-1 break-words', done && 'text-muted-foreground line-through')}
        >
          {card.text}
        </span>
        <ActionMenu label={t('board.cardActions')}>
          <DropdownMenuItem onSelect={onEdit}>{t('board.edit')}</DropdownMenuItem>
          {lanes.length > 0 && (
            <DropdownMenuSub>
              <DropdownMenuSubTrigger>{t('board.moveTo')}</DropdownMenuSubTrigger>
              <DropdownMenuSubContent>
                {lanes.map((lane) => (
                  <DropdownMenuItem key={lane.id} onSelect={lane.onSelect}>
                    {lane.title}
                  </DropdownMenuItem>
                ))}
              </DropdownMenuSubContent>
            </DropdownMenuSub>
          )}
          <DropdownMenuItem className="text-destructive focus:text-destructive" onSelect={onRemove}>
            {t('board.delete')}
          </DropdownMenuItem>
        </ActionMenu>
      </div>
      {subtaskList(card).map(([checked, text], n) => (
        <div key={n} className="mt-1 flex items-start gap-2 pl-6 text-xs text-muted-foreground">
          <TickBox checked={checked} label={text} onToggle={() => onToggleSubtask(n)} />
          <span className={cn('min-w-0 flex-1 break-words', checked && 'line-through')}>
            {text}
          </span>
        </div>
      ))}
      {hasNotes(card) && subtaskList(card).length === 0 && (
        <p className="mt-1 line-clamp-3 whitespace-pre-line break-words pl-6 text-xs text-muted-foreground">
          {notesOf(card)}
        </p>
      )}
    </>
  )
}

/** One-line field: Enter or leaving it reports the text, Escape reports null. Reports once. */
function TitleField({
  initial = '',
  label,
  onDone
}: {
  initial?: string
  label: string
  onDone: (text: string | null, byKey: boolean) => void
}): React.JSX.Element {
  const settled = useRef(false)
  const finish = (text: string | null, byKey: boolean): void => {
    if (settled.current) return
    settled.current = true
    onDone(text, byKey)
  }
  return (
    <input
      ref={focusOnMount}
      defaultValue={initial}
      placeholder={label}
      aria-label={label}
      onKeyDown={(event) => {
        event.stopPropagation()
        if (isComposing(event)) return
        if (event.key === 'Enter') finish(event.currentTarget.value, true)
        if (event.key === 'Escape') finish(null, true)
      }}
      onBlur={(event) => finish(event.currentTarget.value, false)}
      className={fieldClass}
    />
  )
}

/** Title and notes of a card. Reports only what the user changed, or null when cancelled. */
function CardFields({
  card,
  onDone
}: {
  card: Card
  onDone: (change: CardChange | null, byKey: boolean) => void
}): React.JSX.Element {
  const { t } = useTranslation('workspace')
  const [initial] = useState(() => ({ text: card.text, notes: notesOf(card) }))
  const titleRef = useRef<HTMLInputElement>(null)
  const notesRef = useRef<HTMLTextAreaElement>(null)
  const settled = useRef(false)

  useEffect(() => titleRef.current?.focus(), [])

  const finish = (save: boolean, byKey: boolean): void => {
    if (settled.current) return
    settled.current = true
    const text = titleRef.current?.value ?? initial.text
    const notes = notesRef.current?.value ?? initial.notes
    const change: CardChange = {
      ...(text !== initial.text ? { text } : {}),
      ...(notes !== initial.notes ? { notes } : {})
    }
    onDone(save ? change : null, byKey)
  }

  return (
    <fieldset
      className="flex min-w-0 flex-col gap-1.5"
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) finish(true, false)
      }}
      onKeyDown={(event) => {
        event.stopPropagation()
        if (isComposing(event)) return
        const saves = event.target === titleRef.current || event.metaKey || event.ctrlKey
        if (event.key === 'Enter' && saves) {
          event.preventDefault()
          finish(true, true)
        }
        if (event.key === 'Escape') finish(false, true)
      }}
    >
      <input
        ref={titleRef}
        defaultValue={initial.text}
        aria-label={t('board.cardTitle')}
        className={fieldClass}
      />
      <textarea
        ref={notesRef}
        defaultValue={initial.notes}
        placeholder={t('board.cardNotes')}
        aria-label={t('board.cardNotes')}
        rows={3}
        className={cn(fieldClass, 'resize-y text-xs')}
      />
    </fieldset>
  )
}

function TickBox({
  checked,
  label,
  onToggle
}: {
  checked: boolean
  label: string
  onToggle: () => void
}): React.JSX.Element {
  return (
    <button
      type="button"
      role="checkbox"
      aria-checked={checked}
      aria-label={label}
      onClick={onToggle}
      onDoubleClick={(event) => event.stopPropagation()}
      className="mt-0.5 flex size-4 shrink-0 items-center justify-center rounded-sm border border-border hover:border-primary focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
    >
      {checked && <Check size={12} className="text-success" aria-hidden="true" />}
    </button>
  )
}

function ToolbarButton({
  label,
  disabled,
  onClick,
  children
}: {
  label: string
  disabled?: boolean
  onClick: () => void
  children: ReactNode
}): React.JSX.Element {
  return (
    <button
      type="button"
      title={label}
      aria-label={label}
      disabled={disabled}
      onClick={onClick}
      className="flex size-6 shrink-0 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-40"
    >
      {children}
    </button>
  )
}

function ActionMenu({
  label,
  children
}: {
  label: string
  children: ReactNode
}): React.JSX.Element {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          title={label}
          aria-label={label}
          onDoubleClick={(event) => event.stopPropagation()}
          className={cn(
            'flex size-6 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-secondary hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring',
            revealClass
          )}
        >
          <MoreHorizontal size={14} aria-hidden="true" />
        </button>
      </DropdownMenuTrigger>
      {/* Rename and edit focus their own field; the menu must not take focus back. */}
      <DropdownMenuContent align="end" onCloseAutoFocus={(event) => event.preventDefault()}>
        {children}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}
