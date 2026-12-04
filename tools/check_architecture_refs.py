"""Offline checker for explicit file references in the architecture documents.

Standard library only. It never touches the network, never reads credentials and
never guesses: a reference it cannot resolve from the document alone is reported
as unresolved context, not as an error and not as a success.

What it checks
--------------
* **Explicit repository file references** in ``docs/architecture.md``: code spans
  of the form ``path``, ``path:line`` or ``path:start-end``. The path must
  resolve to an existing file below the repository root, and the line range must
  be well formed and inside that file.
* **Local markdown links** in ``README.md`` and ``docs/architecture.md``: a
  relative target must resolve to an existing file. Reference definitions are
  checked even if unused; full and collapsed uses without definitions are flagged.

A code span names a repository path and is resolved against the repository
root. A markdown link is resolved against the directory of the document that
holds it, the way a reader would follow it. Both documents are checked by
default; ``--doc`` selects others.

What it reports
---------------
``missing_file``
    The path was explicit and resolvable, but no such file exists.
``invalid_range``
    The line range is reversed, zero, or outside the file it points at.
``fragment_link``
    A local link carries a ``#fragment`` anchor. The file is checked; the
    anchor itself is not validated (see the limits below).
``external_link``
    A link points outside the repository. The target is recorded, never
    fetched and never resolved.
``unresolved_context``
    The reference names a file or a line without saying which file: a bare
    ``:186`` that leans on the sentence before it, or a shorthand path such as
    ``flash/runtime.rs`` whose owning module is only implied by the prose.
    Resolving these needs the surrounding sentence, so they are flagged and
    left for a human.

Limits
------
This is a **textual** check. It does not validate that a cited line contains
the thing the document claims, does not check that a cited function exists, and
does not render markdown. It compares characters and file names only.
It is not a complete Markdown parser; shortcut references and complex escaping
or multiline definitions are not fully recognized. Runtime ``.env`` citations
are flagged as unresolved and never inspected.

Invocation
----------
From the repository root::

    python tools/check_architecture_refs.py

The default documents are ``README.md`` and ``docs/architecture.md``::

    python tools/check_architecture_refs.py --root . --doc README.md \\
        --doc docs/architecture.md

Output is one JSON object on stdout. Exit code 0 means no findings, 1 means
findings were reported or the run failed. ``--root`` sets the directory the
paths are resolved against; ``--doc`` may be repeated and each document must
live below that root.
"""
import argparse
import json
from pathlib import Path
import re
import sys


TOOL_VERSION = '1'
DEFAULT_DOCUMENTS = ('README.md', 'docs/architecture.md')

#: Path prefixes that make a reference explicit about where it lives.
REPOSITORY_PREFIXES = ('src/', 'docs/', 'tools/', 'tests/', 'examples/', 'scripts/')

#: Extensions that make a code span look like a file reference at all.
REFERENCE_EXTENSIONS = ('.rs', '.md', '.toml', '.py', '.json', '.yml', '.yaml',
                         '.lock', '.txt', '.example')

#: `path`, `path:line`, `path:start-end`. The path holds no colon and no
#: space, so the optional line part is unambiguous.
REFERENCE = re.compile(
    r'^(?P<path>[^\s`:,;()\[\]<>|"]+)'
    r'(?::(?P<start>\d+)(?:-(?P<end>\d+))?)?$')

#: A bare line reference with no file of its own: `:186`, `:115-120`.
BARE_LINE = re.compile(r'^:(?P<start>\d+)(?:-(?P<end>\d+))?$')

#: A markdown link or image: `[text](target)` or `![alt](target)`.
MARKDOWN_LINK = re.compile(r'!?\[[^\]]*\]\((?P<target>(?:[^()]|\([^()]*\))*)\)')
REFERENCE_DEFINITION = re.compile(r'^\s{0,3}\[(?P<label>[^\]]+)\]:\s*(?P<target>\S.*)$')
REFERENCE_LINK = re.compile(r'!?\[(?P<text>[^\]]+)\]\[(?P<label>[^\]]*)\]')

#: Anything that looks like a URI scheme, so the target is not a local file.
URI_SCHEME = re.compile(r'^[A-Za-z][A-Za-z0-9+.\-]*:')

#: A markdown link target that only carries an anchor.
ANCHOR_ONLY = re.compile(r'^#')


class Finding:
    """One reported problem, with the place in the document it came from."""

    def __init__(self, kind, doc, line, text, detail=None):
        self.kind = kind
        self.doc = doc
        self.line = line
        self.text = text
        self.detail = detail

    def as_dict(self):
        body = {'kind': self.kind, 'doc': self.doc, 'line': self.line,
                'text': self.text}
        if self.detail:
            body['detail'] = self.detail
        return body

    def __repr__(self):
        return 'Finding(%r, %r, line=%r)' % (self.kind, self.doc, self.line)


def strip_code_fences(lines):
    """Blank out the body of fenced code blocks, keeping the line count.

    A fenced block holds source code, not citations, so its lines are not
    scanned for references. The fence markers themselves are kept as blanks so
    that every later line number still matches the file. A fence opened with
    more ticks than three is closed only by a fence of at least that many.
    """
    cleaned = []
    fence = None
    for line in lines:
        stripped = line.lstrip()
        if fence is None:
            if stripped.startswith('```') or stripped.startswith('~~~'):
                marker = stripped[0]
                fence = marker * (len(stripped) - len(stripped.lstrip(marker)))
                cleaned.append('')
                continue
            cleaned.append(line)
        else:
            if stripped.startswith(fence) and not stripped.rstrip().strip(fence[0]):
                fence = None
            cleaned.append('')
    return cleaned


def code_spans(text):
    """The inline code spans of one line, in order.

    A span is the text between backticks. Two backticks or more delimit a
    span too, and a span never crosses a line.
    """
    spans = []
    index = 0
    while True:
        start = text.find('`', index)
        if start == -1:
            break
        ticks = 0
        while start + ticks < len(text) and text[start + ticks] == '`':
            ticks += 1
        marker = '`' * ticks
        end = text.find(marker, start + ticks)
        if end == -1:
            break
        spans.append(text[start + ticks:end])
        index = end + ticks
    return spans


def looks_like_reference(span):
    """True when a code span names a file, with or without a line number."""
    if '/' not in span and '.' not in span:
        return False
    path = span.split(':', 1)[0]
    if not path or path.endswith('/'):
        return False
    dotted_path = (REFERENCE.fullmatch(path) is not None and '/' in path
                   and '.' in path.rsplit('/', 1)[-1])
    return (is_explicit_path(path) or path.lower().endswith(REFERENCE_EXTENSIONS)
            or dotted_path)


def is_explicit_path(path):
    """True when the path says where it lives, so it can be resolved."""
    if path.startswith('../') or path.startswith('./'):
        return True
    return path.startswith(REPOSITORY_PREFIXES)


def is_inside(root, candidate):
    """True when a path sits below a directory.

    `Path.is_relative_to` needs Python 3.9; the check is spelled out so the
    tool also runs on older interpreters.
    """
    try:
        candidate.relative_to(root)
    except ValueError:
        return False
    return True


def resolve_path(root, document, path, relative_to_document=False):
    """The file a reference points at, or None when it escapes the root.

    A code span names a repository path, so it is resolved against the root.
    A markdown link is resolved against the directory of the document that
    holds it, which is how a reader would follow the link.
    """
    if path.startswith('../') or path.startswith('./'):
        candidate = (document.parent / path).resolve()
    elif relative_to_document:
        candidate = (document.parent / path).resolve()
    else:
        candidate = (root / path).resolve()
    if not is_inside(root.resolve(), candidate):
        return None
    return candidate


def line_count(path):
    """The number of lines in a file, counted the way an editor does."""
    with path.open('r', encoding='utf-8', errors='replace') as stream:
        return sum(1 for _ in stream)


def check_range(start, end, total):
    """Decide whether a line range is usable inside the file it points at."""
    if start is None:
        return None
    first = int(start)
    last = int(end) if end is not None else first
    if first < 1:
        return 'line numbers start at 1'
    if last < first:
        return 'range end %d is before its start %d' % (last, first)
    if last > total:
        return 'line %d is past the end of the file (%d lines)' % (last, total)
    return None


def check_reference(root, document, doc_name, line, span, findings):
    """Check one inline code span that looks like a file reference."""
    if BARE_LINE.match(span):
        findings.append(Finding('unresolved_context', doc_name, line, span,
                                'the line number names no file of its own'))
        return
    if not looks_like_reference(span):
        return
    match = REFERENCE.match(span)
    if not match:
        path, separator, _ = span.partition(':')
        if separator and REFERENCE.fullmatch(path):
            kind = 'invalid_range' if is_explicit_path(path) else 'unresolved_context'
            findings.append(Finding(kind, doc_name, line, span,
                                    'malformed line citation'))
        return
    path = match.group('path')
    if Path(path).name == '.env':
        findings.append(Finding('unresolved_context', doc_name, line, span,
                                'runtime environment file is not inspected'))
        return
    if not is_explicit_path(path):
        # The owning module is only implied by the prose around it.
        findings.append(Finding('unresolved_context', doc_name, line, span,
                                'the path omits the directory that holds it'))
        return
    target = resolve_path(root, document, path)
    if target is None or not target.is_file():
        findings.append(Finding('missing_file', doc_name, line, span,
                                'no such file in the repository'))
        return
    problem = check_range(match.group('start'), match.group('end'),
                          line_count(target))
    if problem:
        findings.append(Finding('invalid_range', doc_name, line, span, problem))


def split_link_target(target):
    """The path part of a link target, without its optional title.

    Markdown allows double-quoted, single-quoted and parenthesized titles;
    the title is not part of the path.
    """
    target = target.strip()
    quoted = re.search(r'''\s+(?:"[^"]*"|'[^']*'|\([^()]*\))$''', target)
    if quoted:
        target = target[:quoted.start()].strip()
    if target.startswith('<') and target.endswith('>'):
        return target[1:-1]
    return target


def check_link(root, document, doc_name, line, target, findings):
    """Check one markdown link target."""
    target = split_link_target(target)
    if not target:
        return
    if ANCHOR_ONLY.match(target):
        findings.append(Finding('fragment_link', doc_name, line, target,
                                'the anchor is not checked'))
        return
    if URI_SCHEME.match(target):
        findings.append(Finding('external_link', doc_name, line, target,
                                'the target is outside the repository'))
        return
    path, _, fragment = target.partition('#')
    if not path:
        findings.append(Finding('fragment_link', doc_name, line, target,
                                'the anchor is not checked'))
        return
    if fragment:
        findings.append(Finding('fragment_link', doc_name, line, target,
                                'the anchor is not checked'))
    resolved = resolve_path(root, document, path, relative_to_document=True)
    if resolved is None or not resolved.is_file():
        findings.append(Finding('missing_file', doc_name, line, target,
                                'no such file in the repository'))


def check_document(root, document):
    """Every finding for one document, in the order the document has them."""
    root = Path(root).resolve()
    document = Path(document).resolve()
    doc_name = document.relative_to(root).as_posix() \
        if is_inside(root, document) else document.as_posix()
    text = document.read_text(encoding='utf-8', errors='replace')
    findings = []
    lines = strip_code_fences(text.split('\n'))
    definitions = {}
    for number, line in enumerate(lines, 1):
        match = REFERENCE_DEFINITION.match(line)
        if match:
            label = ' '.join(match.group('label').split()).casefold()
            if label not in definitions:
                definitions[label] = (number, match.group('target'))
    for number, line in enumerate(lines, 1):
        definition = REFERENCE_DEFINITION.match(line)
        if definition:
            label = ' '.join(definition.group('label').split()).casefold()
            if definitions[label][0] == number:
                check_link(root, document, doc_name, number,
                           definition.group('target'), findings)
            continue
        for span in code_spans(line):
            check_reference(root, document, doc_name, number, span, findings)
        for match in MARKDOWN_LINK.finditer(line):
            check_link(root, document, doc_name, number, match.group('target'),
                       findings)
        for match in REFERENCE_LINK.finditer(line):
            label = ' '.join((match.group('label') or match.group('text')).split()).casefold()
            if label not in definitions:
                findings.append(Finding('unresolved_context', doc_name, number,
                                        match.group(), 'undefined reference link'))
    return findings


class SafeParser(argparse.ArgumentParser):
    """Do not echo untrusted argument values, paths, or parser exceptions."""

    def error(self, message):
        self.exit(2, '{"status": "invalid_arguments"}\n')


def fail(code):
    print(json.dumps({'status': 'failed', 'code': code}, sort_keys=True),
          file=sys.stderr)


def main(argv=None):
    parser = SafeParser(
        prog='check_architecture_refs.py',
        description='Offline check of explicit file references in the '
                    'architecture documents; no network, no rendering.')
    parser.add_argument('--root', default='.',
                        help='repository root the paths are resolved against')
    parser.add_argument('--doc', action='append', default=None,
                        help='document to check; may be repeated')
    args = parser.parse_args(argv)
    try:
        root = Path(args.root).resolve()
        if not root.is_dir():
            raise ValueError('root')
        documents = args.doc if args.doc else list(DEFAULT_DOCUMENTS)
        findings = []
        for name in documents:
            document = (root / name).resolve()
            if not is_inside(root, document):
                raise ValueError('doc')
            if not document.is_file():
                raise ValueError('doc')
            findings.extend(check_document(root, document))
    except (OSError, ValueError):
        fail('invalid_input')
        return 1
    body = {'status': 'findings' if findings else 'ok',
            'tool_version': TOOL_VERSION,
            'findings': [finding.as_dict() for finding in findings]}
    print(json.dumps(body, sort_keys=True))
    return 1 if findings else 0


if __name__ == '__main__':
    sys.exit(main())
