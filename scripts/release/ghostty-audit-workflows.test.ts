import { spawnSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { describe, expect, test } from 'vitest'
import { parse } from 'yaml'

const root = join(dirname(fileURLToPath(import.meta.url)), '../..')
type Step = { name?: string; run?: string; shell?: string }
type Workflow = { jobs: Record<string, { steps: Step[] }> }
const workflow = (name: string): Workflow =>
  parse(readFileSync(join(root, `.github/workflows/${name}.yml`), 'utf8'))

// Execute the workflow shell, but replace Python with a failing helper-test
// command and a succeeding audit. The audit must never mask the first failure.
describe('Ghostty audit CI failure propagation', () => {
  test.each(['release', 'nightly'])('%s fails immediately when audit self-tests fail', (name) => {
    const auditSteps = Object.values(workflow(name).jobs)
      .flatMap((job) => job.steps ?? [])
      .filter((step) => step.name === 'Verify passive Ghostty native linkage')
    expect(auditSteps).toHaveLength(2)
    for (const step of auditSteps) {
      expect(step.shell).toBe('bash')
      expect(step.run).toContain('set -euo pipefail')
      const result = spawnSync(
        'bash',
        [
          '-c',
          `python3() {
  if [[ "$1" == "scripts/release/verify-ghostty-passive-link.test.py" ]]; then return 17; fi
  echo AUDIT_EXECUTED
  return 0
}
${step.run}`
        ],
        { cwd: root, encoding: 'utf8' }
      )
      expect(result.error).toBeUndefined()
      expect(result.status).toBe(17)
      expect(result.stdout).not.toContain('AUDIT_EXECUTED')
    }
  })
})
