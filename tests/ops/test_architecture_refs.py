"""Owned synthetic fixtures only; run with standard-library unittest discovery.

These tests cover the offline architecture citation checker:
missing file, invalid range, fragments/external URLs, and contextual
shorthand (flagged as unresolved context, never guessed).
"""
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

TOOL = Path(__file__).resolve().parents[2] / 'tools' / 'check_architecture_refs.py'
sys.dont_write_bytecode = True

REPO = Path(__file__).resolve().parents[2]


def load_module():
    """Import the checker from its path so the test needs no package layout."""
    spec = importlib.util.spec_from_file_location('check_architecture_refs', TOOL)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class CheckerTests(unittest.TestCase):
    """Every fixture is synthetic and owned by this test file."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(dir=Path.cwd())
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        (self.root / 'src').mkdir()
        (self.root / 'src' / 'main.rs').write_text('\n'.join('line %d' % n
                                                            for n in range(1, 21)) + '\n',
                                                    encoding='utf-8')
        (self.root / 'src' / 'short.rs').write_text('one\ntwo\nthree\n', encoding='utf-8')
        (self.root / 'docs').mkdir()
        (self.root / 'docs' / 'guide.md').write_text('# Guide\n', encoding='utf-8')

    def module(self):
        return load_module()

    def doc(self, body):
        path = self.root / 'docs' / 'architecture.md'
        path.write_text(body, encoding='utf-8')
        return path

    def kinds(self, body):
        module = self.module()
        findings = module.check_document(self.root, self.doc(body))
        return [(f.kind, f.line) for f in findings]

    # --- missing file ---------------------------------------------------
    def test_reference_to_missing_file_is_reported(self):
        findings = self.kinds('See `src/absent.rs:3` for details.\n')
        self.assertEqual(findings, [('missing_file', 1)])

    def test_reference_to_missing_file_without_line_is_reported(self):
        findings = self.kinds('The map lives in `src/absent.rs`.\n')
        self.assertEqual(findings, [('missing_file', 1)])

    def test_explicit_paths_with_arbitrary_extensions_are_checked(self):
        (self.root / 'src' / 'present.sh').write_text('one\n', encoding='utf-8')
        body = ('`src/missing.sh:1` `src/missing.sql:3` `src/present.sh:1` '
                '`src/present.sh:2` `src/missing-no-extension:1`\n')
        module = self.module()
        findings = module.check_document(self.root, self.doc(body))
        self.assertEqual([(f.kind, f.text) for f in findings], [
            ('missing_file', 'src/missing.sh:1'),
            ('missing_file', 'src/missing.sql:3'),
            ('invalid_range', 'src/present.sh:2'),
            ('missing_file', 'src/missing-no-extension:1'),
        ])

    def test_runtime_env_path_is_unresolved_without_inspection(self):
        self.assertEqual(self.kinds('Runtime settings use `./.env`.\n'),
                         [('unresolved_context', 1)])

    def test_local_markdown_link_to_missing_file_is_reported(self):
        findings = self.kinds('See [the guide](missing.md).\n')
        self.assertEqual(findings, [('missing_file', 1)])

    def test_reference_style_missing_and_existing_links(self):
        body = '[missing][X] and [existing][]\n\n[x]: absent.md\n[existing]: guide.md\n'
        self.assertEqual(self.kinds(body), [('missing_file', 3)])

    def test_undefined_reference_style_link_is_unresolved(self):
        self.assertEqual(self.kinds('[link][unknown]\n'), [('unresolved_context', 1)])

    def test_existing_reference_and_link_are_accepted(self):
        findings = self.kinds('See `src/main.rs:3` and [guide](guide.md).\n')
        self.assertEqual(findings, [])

    def test_empty_file_has_no_valid_line_one(self):
        (self.root / 'src' / 'empty.rs').write_text('', encoding='utf-8')
        self.assertEqual(self.kinds('`src/empty.rs:1`\n'), [('invalid_range', 1)])

    def test_unreadable_citation_is_a_failed_run(self):
        module = self.module()
        doc = self.doc('`src/main.rs:1`\n')
        original = Path.open

        def open_with_failure(path, *args, **kwargs):
            if path == self.root / 'src' / 'main.rs':
                raise OSError('synthetic read failure')
            return original(path, *args, **kwargs)

        with mock.patch.object(Path, 'open', open_with_failure):
            with self.assertRaises(OSError):
                module.check_document(self.root, doc)

    # --- invalid range --------------------------------------------------
    def test_malformed_citation_ranges_are_reported(self):
        for citation in ('src/main.rs:1-bad', 'src/main.rs:1-', 'src/main.rs:bad'):
            with self.subTest(citation=citation):
                self.assertEqual(self.kinds('`%s`\n' % citation), [('invalid_range', 1)])

    def test_reversed_line_range_is_reported(self):
        findings = self.kinds('Range `src/main.rs:20-5` is wrong.\n')
        self.assertEqual(findings, [('invalid_range', 1)])

    def test_line_beyond_end_of_file_is_reported(self):
        findings = self.kinds('Line `src/main.rs:999` does not exist.\n')
        self.assertEqual(findings, [('invalid_range', 1)])

    def test_range_beyond_end_of_file_is_reported(self):
        findings = self.kinds('Range `src/main.rs:5-999` does not exist.\n')
        self.assertEqual(findings, [('invalid_range', 1)])

    def test_zero_line_is_reported_as_invalid_range(self):
        findings = self.kinds('Line `src/main.rs:0` is invalid.\n')
        self.assertEqual(findings, [('invalid_range', 1)])

    def test_valid_range_is_accepted(self):
        findings = self.kinds('Range `src/main.rs:2-4` is fine.\n')
        self.assertEqual(findings, [])

    # --- fragments and external URLs ------------------------------------
    def test_link_with_fragment_is_flagged_not_resolved(self):
        findings = self.kinds('See [policy](../src/main.rs#L4).\n')
        self.assertEqual(findings, [('fragment_link', 1)])

    def test_fragment_on_missing_file_reports_missing_file_too(self):
        findings = self.kinds('See [policy](../src/absent.rs#L4).\n')
        self.assertEqual(sorted(k for k, _ in findings),
                         ['fragment_link', 'missing_file'])

    def test_external_url_link_is_flagged_and_never_fetched(self):
        findings = self.kinds('See [poise](https://github.com/serenity-rs/poise).\n')
        self.assertEqual(findings, [('external_link', 1)])

    def test_image_link_to_external_url_is_flagged(self):
        findings = self.kinds('![Rust](https://example.invalid/badge.svg)\n')
        self.assertEqual(findings, [('external_link', 1)])

    # --- contextual shorthand -------------------------------------------
    def test_bare_line_reference_is_flagged_as_unresolved_context(self):
        findings = self.kinds('calls `decide` (`:186`) for the guard.\n')
        self.assertEqual(findings, [('unresolved_context', 1)])

    def test_bare_range_reference_is_flagged_as_unresolved_context(self):
        findings = self.kinds('the rows (`:115-120`) are listed.\n')
        self.assertEqual(findings, [('unresolved_context', 1)])

    def test_shorthand_path_is_flagged_as_unresolved_context(self):
        findings = self.kinds('See `flash/runtime.rs:48` for the policy.\n')
        self.assertEqual(findings, [('unresolved_context', 1)])

    def test_shorthand_arbitrary_extensions_with_line_numbers_are_unresolved(self):
        body = ('`flash/runtime.sh:48` `db/query.sql:3-5` `flash/runtime.rs:48` '
                '`src/missing.sh:1` `a/b` `object.method()` `a / b` `foo::bar`\n')
        module = self.module()
        findings = module.check_document(self.root, self.doc(body))
        self.assertEqual([(f.kind, f.text) for f in findings], [
            ('unresolved_context', 'flash/runtime.sh:48'),
            ('unresolved_context', 'db/query.sql:3-5'),
            ('unresolved_context', 'flash/runtime.rs:48'),
            ('missing_file', 'src/missing.sh:1'),
        ])

    def test_shorthand_arbitrary_extensions_without_valid_line_are_unresolved(self):
        body = ('`flash/runtime.sh` `flash/runtime.sh:bad` `db/query.sql:1-` '
                '`flash/runtime.rs` `a/b` `object.method()` `a / b` `foo::bar`\n')
        findings = self.module().check_document(self.root, self.doc(body))
        self.assertEqual([(f.kind, f.text) for f in findings], [
            ('unresolved_context', 'flash/runtime.sh'),
            ('unresolved_context', 'flash/runtime.sh:bad'),
            ('unresolved_context', 'db/query.sql:1-'),
            ('unresolved_context', 'flash/runtime.rs'),
        ])

    def test_unresolved_context_is_never_guessed_as_a_missing_file(self):
        findings = self.kinds('See `flash/runtime.rs:48` and `queue.rs:40`.\n')
        self.assertEqual(findings, [('unresolved_context', 1), ('unresolved_context', 1)])

    # --- ordinary prose is not a reference ------------------------------
    def test_plain_code_spans_are_not_treated_as_references(self):
        findings = self.kinds('The `pending` state moves to `running`.\n')
        self.assertEqual(findings, [])

    def test_fenced_code_blocks_are_ignored(self):
        body = ('# Guide\n'
                '```rust\n'
                '// see src/main.rs:3\n'
                'let x = "src/absent.rs:9";\n'
                '```\n'
                'Prose `src/main.rs:3`.\n')
        findings = self.kinds(body)
        self.assertEqual(findings, [])

    def test_long_fences_ignore_shorter_and_invalid_closers(self):
        for marker, other in (('`', '~'), ('~', '`')):
            with self.subTest(marker=marker):
                body = (marker * 4 + 'text\n'
                        + marker * 3 + '\n'
                        + other * 5 + '\n'
                        + marker * 4 + ' not a closing fence\n'
                        + '`src/ignored.rs:1` [ignored](ignored.md)\n'
                        + marker * 5 + '  \n'
                        + 'See `src/missing.rs:1` and [missing](missing.md).\n')
                self.assertEqual(self.kinds(body),
                                 [('missing_file', 7), ('missing_file', 7)])

    def test_bare_word_without_extension_is_not_a_reference(self):
        findings = self.kinds('Call `plan_flash` and `flash::policy::decide`.\n')
        self.assertEqual(findings, [])

    def test_link_with_a_title_still_resolves_the_path(self):
        findings = self.kinds('See [the guide](guide.md "A guide").\n')
        self.assertEqual(findings, [])

    def test_link_with_a_title_to_a_missing_file_is_reported(self):
        findings = self.kinds('See [the guide](absent.md "A guide").\n')
        self.assertEqual(findings, [('missing_file', 1)])

    def test_local_links_with_markdown_title_forms(self):
        for title in ('"A guide"', "'A guide'", '(A guide)'):
            for destination, expected in (('guide.md', []),
                                          ('absent.md', [('missing_file', 'absent.md')])):
                with self.subTest(title=title, destination=destination):
                    body = '[link](%s %s)\n' % (destination, title)
                    findings = self.module().check_document(self.root, self.doc(body))
                    self.assertEqual([(f.kind, f.text) for f in findings], expected)

    def test_longer_fence_is_closed_by_the_same_length(self):
        body = ('````rust\n'
                '// src/absent.rs:1\n'
                '````\n'
                'Prose `src/absent.rs:1`.\n')
        findings = self.kinds(body)
        # The fenced body is ignored; only the prose line is reported.
        self.assertEqual(findings, [('missing_file', 4)])


class CliTests(unittest.TestCase):
    """The command line surface of the checker."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(dir=Path.cwd())
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        (self.root / 'src').mkdir()
        (self.root / 'src' / 'main.rs').write_text('\n'.join('line %d' % n
                                                            for n in range(1, 21)) + '\n',
                                                    encoding='utf-8')
        (self.root / 'docs').mkdir()
        (self.root / 'docs' / 'architecture.md').write_text(
            'See `src/main.rs:3` and `src/absent.rs:4`.\n', encoding='utf-8')
        (self.root / 'README.md').write_text(
            'Read [the guide](docs/architecture.md).\n', encoding='utf-8')

    def cli(self, *args, cwd=None):
        return subprocess.run([sys.executable, '-B', str(TOOL), *map(str, args)],
                              capture_output=True, text=True, timeout=30,
                              cwd=str(cwd) if cwd else None)

    def module(self):
        return load_module()

    def test_cli_reports_findings_as_json_and_exits_nonzero(self):
        result = self.cli('--root', self.root, '--doc', 'docs/architecture.md')
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        body = json.loads(result.stdout)
        self.assertEqual(body['status'], 'findings')
        self.assertEqual([(f['kind'], f['line']) for f in body['findings']],
                         [('missing_file', 1)])

    def test_cli_is_clean_on_a_finding_free_document(self):
        (self.root / 'docs' / 'architecture.md').write_text(
            'See `src/main.rs:3`.\n', encoding='utf-8')
        result = self.cli('--root', self.root, '--doc', 'docs/architecture.md')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        body = json.loads(result.stdout)
        self.assertEqual(body['status'], 'ok')
        self.assertEqual(body['findings'], [])

    def test_cli_defaults_to_the_two_repository_documents(self):
        (self.root / 'docs' / 'architecture.md').write_text(
            'See `src/main.rs:3`.\n', encoding='utf-8')
        (self.root / 'README.md').write_text(
            'Read [the guide](docs/architecture.md).\n', encoding='utf-8')
        result = self.cli('--root', self.root)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        body = json.loads(result.stdout)
        self.assertEqual(body['status'], 'ok')
        self.assertEqual(body['findings'], [])

    def test_cli_reports_a_missing_document_without_a_traceback(self):
        result = self.cli('--root', self.root, '--doc', 'docs/absent.md')
        self.assertEqual(result.returncode, 1)
        self.assertNotIn('Traceback', result.stderr)
        body = json.loads(result.stderr)
        self.assertEqual(body['status'], 'failed')
        self.assertIn('code', body)

    def test_cli_refuses_a_document_outside_the_root(self):
        outside = Path(self.tmp.name).parent / 'outside-architecture.md'
        try:
            outside.write_text('x\n', encoding='utf-8')
            result = self.cli('--root', self.root, '--doc', str(outside))
            self.assertEqual(result.returncode, 1)
            self.assertNotIn('Traceback', result.stderr)
            self.assertEqual(json.loads(result.stderr)['status'], 'failed')
        finally:
            if outside.exists():
                outside.unlink()

    def test_module_docstring_documents_the_invocation(self):
        module = self.module()
        doc = module.__doc__ or ''
        self.assertIn('check_architecture_refs.py', doc)
        self.assertIn('--root', doc)


class RepositoryTests(unittest.TestCase):
    """The checker runs over the real repository documents and synthetic fixtures offline."""

    def module(self):
        return load_module()

    def _synthetic_document(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        (root / 'src').mkdir()
        (root / 'src' / 'main.rs').write_text(
            'line 1\nline 2\nline 3\n',
            encoding='utf-8',
        )
        (root / 'docs').mkdir()
        (root / 'docs' / 'guide.md').write_text('# Guide\n\n## Section\n', encoding='utf-8')
        doc = root / 'docs' / 'architecture.md'
        doc.write_text(
            '# Synthetic Architecture\n'
            'Valid citation: `src/main.rs:2` and [guide](guide.md).\n'
            'Contextual shorthand: `flash/runtime.rs:48`.\n'
            'Bare line shorthand: `:186`.\n'
            'Fragment link: [guide section](guide.md#section).\n',
            encoding='utf-8',
        )
        return root, doc

    def test_repository_documents_are_reported_without_crashing(self):
        module = self.module()
        root, doc = self._synthetic_document()
        findings = module.check_document(root, doc)
        kinds = sorted({f.kind for f in findings})
        # Synthetic document uses contextual shorthand on purpose; the checker
        # must flag it, never resolve it by guessing.
        self.assertNotIn('missing_file', kinds)
        self.assertNotIn('invalid_range', kinds)
        self.assertIn('unresolved_context', kinds)
        unresolved = [(f.line, f.text) for f in findings if f.kind == 'unresolved_context']
        self.assertIn((3, 'flash/runtime.rs:48'), unresolved)
        self.assertIn((4, ':186'), unresolved)
        for finding in findings:
            self.assertGreater(finding.line, 0)
            self.assertTrue(finding.text)

    def test_repository_readme_local_links_all_resolve(self):
        module = self.module()
        findings = module.check_document(REPO, REPO / 'README.md')
        broken = [f for f in findings if f.kind == 'missing_file']
        self.assertEqual(broken, [])
        # The README links out to GitHub and the crate sites on purpose.
        external = [f for f in findings if f.kind == 'external_link']
        self.assertTrue(external)
        for finding in external:
            self.assertTrue(finding.text.startswith('http'))

    def test_repository_document_has_no_broken_local_links(self):
        module = self.module()
        findings = [f for f in module.check_document(REPO, REPO / 'docs' / 'architecture.md')
                    if f.kind in ('missing_file', 'invalid_range')]
        self.assertEqual(findings, [])

    def test_repository_document_fragments_are_flagged_not_resolved(self):
        module = self.module()
        root, doc = self._synthetic_document()
        findings = module.check_document(root, doc)
        fragments = [f for f in findings if f.kind == 'fragment_link']
        self.assertTrue(fragments)
        for finding in fragments:
            self.assertIn('#', finding.text)


if __name__ == '__main__':
    unittest.main()
