"""Check regression floors separately from the unchanged evaluation harness."""
import json
from pathlib import Path
import subprocess
import unittest


class Quality(unittest.TestCase):
    def test_pinned_scorecard(self):
        result = subprocess.check_output(['cargo', 'test', '--release', '--locked',
            '--offline', '--test', 'evaluation', '--', '--nocapture'],
            cwd=Path(__file__).resolve().parent, text=True, stderr=subprocess.STDOUT)
        rows = [json.loads(line.split('SCORECARD ', 1)[1]) for line in result.splitlines()
                if 'SCORECARD ' in line]
        self.assertEqual(len(rows), 1)
        row = rows[0]
        print(row)
        for key, value in dict(distinct=107, answerable=82, citation_checked=82,
                               no_answer_total=25, no_answer_correct=25, leaks=0).items():
            self.assertEqual(row[key], value, key)
        self.assertGreaterEqual(row['top1_hits'], 74)
        self.assertGreaterEqual(row['top5_hits'], 76)
        self.assertLessEqual(row['citation_errors'], 6)


if __name__ == '__main__':
    unittest.main()
