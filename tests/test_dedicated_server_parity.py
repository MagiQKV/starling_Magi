import json
import tempfile
import unittest
from pathlib import Path

from tools.test_dedicated_server_parity import (
    CONVENTION_TAGS_PATH,
    check_convention_tags,
    convention_tag_sets,
)


class DedicatedServerConventionTagsTest(unittest.TestCase):
    def test_convention_tag_sets_reads_live_file(self):
        tags = convention_tag_sets()
        self.assertIn('minecraft:item', tags)
        self.assertIn('minecraft:block', tags)
        self.assertIn('minecraft:damage_type', tags)
        self.assertIn('minecraft:worldgen/biome', tags)
        self.assertTrue(tags['minecraft:item'])
        self.assertTrue(tags['minecraft:block'])
        for reg, ids in tags.items():
            self.assertTrue(reg.startswith('minecraft:'), reg)
            for tag_id in ids:
                self.assertFalse(tag_id.startswith('minecraft:'), tag_id)

    def test_exact_match_passes_and_strips_extra_tag_lines(self):
        expected = {
            'minecraft:block': {'c:ores', 'neoforge:ores'},
            'minecraft:item': {'c:ingots/iron'},
            'minecraft:worldgen/structure': {'c:hidden_from_village'},
        }
        sunrise = [
            'config minecraft:update_tags 3 registries',
            'config-tags minecraft:banner_pattern 1 aaa',
            'config-tags minecraft:block 300 bbb',
            'config-tags minecraft:item 236 ccc',
            'config-extra-tags minecraft:block c:ores neoforge:ores',
            'config-extra-tags minecraft:item c:ingots/iron',
            'config minecraft:finish_configuration',
        ]
        filtered, errors = check_convention_tags(sunrise, expected_tags=expected)
        self.assertEqual(errors, [])
        self.assertEqual(
            filtered,
            [
                'config minecraft:update_tags 3 registries',
                'config-tags minecraft:banner_pattern 1 aaa',
                'config-tags minecraft:block 300 bbb',
                'config-tags minecraft:item 236 ccc',
                'config minecraft:finish_configuration',
            ],
        )

    def test_missing_convention_tag_is_reported(self):
        expected = {
            'minecraft:block': {'c:ores', 'c:stones'},
        }
        sunrise = [
            'config-tags minecraft:block 300 bbb',
            'config-extra-tags minecraft:block c:ores',
        ]
        _, errors = check_convention_tags(sunrise, expected_tags=expected)
        self.assertEqual(
            errors,
            ['error: minecraft:block missing built-in convention tags: c:stones'],
        )

    def test_unexpected_non_minecraft_tag_is_reported(self):
        expected = {
            'minecraft:item': {'c:ingots/iron'},
        }
        sunrise = [
            'config-tags minecraft:banner_pattern 1 aaa',
            'config-tags minecraft:item 236 ccc',
            'config-extra-tags minecraft:banner_pattern rogue:banner',
            'config-extra-tags minecraft:item c:ingots/iron sunrise:extra',
        ]
        _, errors = check_convention_tags(sunrise, expected_tags=expected)
        self.assertEqual(
            errors,
            [
                'error: minecraft:banner_pattern sent unexpected non-minecraft tags: rogue:banner',
                'error: minecraft:item sent unexpected non-minecraft tags: sunrise:extra',
            ],
        )

    def test_adding_tag_to_convention_file_updates_expected_set_automatically(self):
        data = json.loads(CONVENTION_TAGS_PATH.read_text(encoding='utf-8'))
        data['registries'][0]['tags'].append({
            'const': 'SYNTHETIC_TEST',
            'id': 'c:synthetic_test_tag',
            'values': [],
        })
        with tempfile.TemporaryDirectory() as tmp:
            custom = Path(tmp) / 'convention_tags.json'
            custom.write_text(json.dumps(data), encoding='utf-8')
            tags = convention_tag_sets(custom)
        reg = data['registries'][0]['registry']
        if ':' not in reg:
            reg = f'minecraft:{reg}'
        self.assertIn('c:synthetic_test_tag', tags[reg])

    def test_empty_transcript_without_config_tags_reports_error(self):
        expected = {
            'minecraft:block': {'c:ores'},
        }
        _, errors = check_convention_tags(['config minecraft:finish_configuration'], expected_tags=expected)
        self.assertEqual(errors, ['error: transcript contains no config-tags rows'])

    def test_unmatched_config_tags_registries_report_error(self):
        expected = {
            'minecraft:block': {'c:ores'},
        }
        _, errors = check_convention_tags(['config-tags minecraft:banner_pattern 1 aaa'], expected_tags=expected)
        self.assertEqual(
            errors,
            ['error: no expected built-in convention tags matched synced config-tags registries'],
        )


if __name__ == '__main__':
    unittest.main()
