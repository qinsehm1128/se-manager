import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import type { ToolCall } from '@/lib/acp-api'
import { SubagentFollowPanel } from './SubagentFollowPanel'
import { extractSubagentRuns } from './subagent-model'

describe('extractSubagentRuns', () => {
  it('returns empty array when tool calls contain no subagent data', () => {
    const calls: ToolCall[] = [
      {
        toolCallId: 't-read',
        kind: 'read',
        status: 'completed',
        title: 'Read file',
        rawInput: { file_path: 'src/index.ts' }
      },
      {
        toolCallId: 't-exec',
        kind: 'execute',
        status: 'completed',
        title: 'Run tests',
        rawInput: { command: 'bun test' }
      }
    ]
    expect(extractSubagentRuns(calls)).toEqual([])
  })

  it('extracts real subagent status, identifiers, prompt, output, and parent-linked child calls', () => {
    const calls: ToolCall[] = [
      {
        toolCallId: 'sub-1',
        kind: 'think',
        status: 'completed',
        title: 'Task',
        rawInput: {
          subagent_type: 'explore',
          description: 'Inspect auth handlers',
          prompt: 'Find all OAuth token handlers'
        },
        rawOutput: {
          agentId: 'agent-child-42',
          output: 'Found 3 OAuth handlers in src/auth/'
        },
        _meta: {
          parentToolCallId: 'root-call-1'
        }
      },
      {
        toolCallId: 'child-read-1',
        kind: 'read',
        status: 'completed',
        title: 'Read auth.ts',
        rawInput: { file_path: 'src/auth/oauth.ts' },
        _meta: {
          claudeCode: {
            parentToolUseId: 'sub-1'
          }
        }
      }
    ]

    const runs = extractSubagentRuns(calls)
    expect(runs).toHaveLength(1)
    expect(runs[0]).toMatchObject({
      id: 'sub-1',
      title: 'Inspect auth handlers',
      status: 'completed',
      subagentType: 'explore',
      parentToolCallId: 'root-call-1',
      childSessionId: 'agent-child-42',
      prompt: 'Find all OAuth token handlers',
      output: 'Found 3 OAuth handlers in src/auth/'
    })
    expect(runs[0]?.childCalls).toEqual([
      {
        toolCallId: 'child-read-1',
        label: 'Read oauth.ts',
        status: 'completed'
      }
    ])
  })
})

describe('SubagentFollowPanel', () => {
  it('hides the entry completely when an agent provides no subagent data', () => {
    const { container } = render(
      <SubagentFollowPanel
        toolCalls={[
          {
            toolCallId: 't-1',
            kind: 'read',
            status: 'completed',
            title: 'Read README.md',
            rawInput: { path: 'README.md' }
          }
        ]}
      />
    )
    expect(container.firstChild).toBeNull()
    expect(screen.queryByTestId('subagent-follow-panel')).not.toBeInTheDocument()
  })

  it('renders a status list and read-only follow-up view displaying only real received fields', () => {
    const toolCalls: ToolCall[] = [
      {
        toolCallId: 'sub-active',
        kind: 'think',
        status: 'in_progress',
        title: 'Task',
        rawInput: {
          subagent_type: 'research',
          description: 'Trace ACP events',
          prompt: 'Check event delivery in client.rs'
        }
      },
      {
        toolCallId: 'sub-done',
        kind: 'think',
        status: 'completed',
        title: 'Task',
        rawInput: {
          description: 'Audit redaction rules',
          prompt: 'Verify memory_index/redact.rs'
        },
        content: [
          {
            type: 'content',
            content: { type: 'text', text: 'Redaction covers PEM, Bearer, and provider keys.' }
          }
        ],
        _meta: {
          childSessionId: 'child-ses-9'
        }
      }
    ]

    render(<SubagentFollowPanel toolCalls={toolCalls} />)

    const panel = screen.getByTestId('subagent-follow-panel')
    expect(panel).toBeInTheDocument()

    // Expand the subagent status list
    const toggle = screen.getByRole('button', { name: /Subagents \(2\)/ })
    fireEvent.click(toggle)

    // First run selected by default — shows real ID & type, omits absent Parent/Session fields
    const activeDetail = screen.getByTestId('subagent-detail-sub-active')
    expect(activeDetail).toHaveTextContent('ID: sub-active')
    expect(activeDetail).toHaveTextContent('research')
    expect(activeDetail).toHaveTextContent('Check event delivery in client.rs')
    expect(activeDetail).toHaveTextContent('Waiting for output')
    expect(activeDetail).not.toHaveTextContent('Parent:')
    expect(activeDetail).not.toHaveTextContent('Session:')
    // Strictly read-only: no editable textbox
    expect(screen.queryByRole('textbox')).not.toBeInTheDocument()

    // Switch to the second subagent run
    fireEvent.click(screen.getByRole('button', { name: /Audit redaction rules/ }))
    const doneDetail = screen.getByTestId('subagent-detail-sub-done')
    expect(doneDetail).toHaveTextContent('Session: child-ses-9')
    expect(doneDetail).toHaveTextContent('Redaction covers PEM, Bearer, and provider keys.')
  })
})
