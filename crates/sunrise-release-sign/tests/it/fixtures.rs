//! Builds signed once by tools/ci/sign_release.sh and sign_native_build.sh; release-verify runs this on a copy.
use std::path::{Path, PathBuf};
use sunrise_release_sign as release;
use sunrise_release_sign::native_build;
use sunrise_release_sign::{Channel, PublicKey, SIGNATURE, SIGNATURE_V2, SUMS};

const LINUX: &str = "sunrise-linux-x86_64.tar.gz";
const SDK_BUILD: &str = "0123456789abcdef0123456789abcdef01234567";
const TARGET: &str = "x86_64-unknown-linux-gnu";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/signed")
}

fn read(path: &str) -> Vec<u8> {
    std::fs::read(fixtures().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn text(path: &str) -> String {
    String::from_utf8(read(path)).unwrap()
}

fn keys() -> Vec<PublicKey> {
    release::parse_keys(&text("test.pub")).unwrap()
}

fn digest_of(dir: &str, asset: &str) -> String {
    release::sha256_hex(&read(&format!("{dir}/{asset}")))
}

#[test]
fn a_release_signed_by_the_script_installs_and_nothing_else_passes_for_it() {
    let (sums, signature) = (
        read(&format!("release/{SUMS}")),
        text(&format!("release/{SIGNATURE}")),
    );
    let digest =
        |tag: &str| release::signed_digest(tag, LINUX, Some(&sums), Some(&signature), &keys());
    let signed = digest("v2026.10.19").unwrap();
    assert_eq!(signed, digest_of("release", LINUX));
    assert!(release::check(LINUX, &signed, &digest_of("release", LINUX)).is_ok());
    assert!(
        release::check(
            LINUX,
            &signed,
            &digest_of("release", "sunrise-windows-x64.zip")
        )
        .is_err()
    );
    for tag in ["v2026.10.20", "nightly", "dev", "sdk-v2026.10.19"] {
        assert!(digest(tag).is_err(), "{tag}");
    }
    assert!(
        release::signed_digest("v2026.10.19", LINUX, Some(&sums), Some(&signature), &[]).is_err()
    );
    let mut changed = sums.clone();
    changed[0] ^= 1;
    assert!(
        release::signed_digest(
            "v2026.10.19",
            LINUX,
            Some(&changed),
            Some(&signature),
            &keys()
        )
        .is_err()
    );
}

#[test]
fn a_build_installs_by_its_own_version_and_never_by_the_channel_or_the_other_channel() {
    for (channel, dir, version, other, public_key) in [
        (
            Channel::Nightly,
            "nightly",
            "nightly-2026-10-28-0c02067",
            Channel::Dev,
            "test.pub",
        ),
        (
            Channel::Dev,
            "dev",
            "dev-2026-11-13-0c02067",
            Channel::Nightly,
            "dev/ephemeral.pub",
        ),
    ] {
        let sums = read(&format!("{dir}/{SUMS}"));
        let v2 = text(&format!("{dir}/{SIGNATURE_V2}"));
        let channel_signature = text(&format!("{dir}/{SIGNATURE}"));
        let keys = release::parse_keys(&text(public_key)).unwrap();
        let digest = |channel, version: &str, signature: &str| {
            release::build_digest(channel, version, LINUX, Some(&sums), Some(signature), &keys)
        };
        assert_eq!(
            digest(channel, version, &v2),
            Ok(digest_of(dir, LINUX)),
            "{version}"
        );
        assert!(
            digest(channel, version, &channel_signature).is_err(),
            "{version}"
        );
        assert!(digest(other, version, &v2).is_err(), "{version}");
        assert!(digest(channel, &version.replace("0c02067", "0c02068"), &v2).is_err());
        assert!(release::verify(channel.tag(), &sums, &channel_signature, &keys).is_ok());
        assert!(release::verify(version, &sums, &channel_signature, &keys).is_err());
        assert!(
            release::signed_digest(
                channel.tag(),
                LINUX,
                Some(&sums),
                Some(&channel_signature),
                &keys
            )
            .is_err()
        );
    }
}

#[test]
fn an_sdk_installs_only_as_the_sdk_of_its_build() {
    let (sums, signature) = (
        read(&format!("sdk/{SUMS}")),
        text(&format!("sdk/{SIGNATURE}")),
    );
    let digest = release::sdk_digest(
        SDK_BUILD,
        "sdk.json",
        Some(&sums),
        Some(&signature),
        &keys(),
    );
    assert_eq!(digest, Ok(digest_of("sdk", "sdk.json")));
    let other = "f".repeat(40);
    assert!(
        release::sdk_digest(&other, "sdk.json", Some(&sums), Some(&signature), &keys()).is_err()
    );
    let tag = format!("{}{SDK_BUILD}", release::SDK_PREFIX);
    assert!(
        release::signed_digest(&tag, "sdk.json", Some(&sums), Some(&signature), &keys()).is_err()
    );
}

#[test]
fn a_native_build_signed_by_the_script_verifies_for_its_own_request_only() {
    let mods = vec![
        native_build::Mod {
            id: "zoom".into(),
            version: "2.0.0".into(),
            sha256: "b".repeat(64),
        },
        native_build::Mod {
            id: "minimap".into(),
            version: "1.4.0".into(),
            sha256: "a".repeat(64),
        },
    ];
    let request =
        native_build::Request::new(TARGET, "656064105c0e1fbd0a8f1d6e5f5d3a8b3c2e1f00", mods)
            .unwrap();
    let key = request.key();
    let asset = native_build::archive(&key, TARGET);
    let dir = "native-build";
    let signature = text(&format!("{dir}/{}", native_build::signature(&key, TARGET)));
    let sha = digest_of(dir, &asset);
    assert_eq!(
        native_build::verify(&key, TARGET, &sha, &asset, &signature, &keys()),
        Ok(())
    );
    assert!(
        native_build::verify(
            &key,
            "aarch64-apple-darwin",
            &sha,
            &asset,
            &signature,
            &keys()
        )
        .is_err()
    );
    assert!(
        native_build::verify(&key, TARGET, &"0".repeat(64), &asset, &signature, &keys()).is_err()
    );
    assert!(
        native_build::verify(&"e".repeat(64), TARGET, &sha, &asset, &signature, &keys()).is_err()
    );
    assert!(
        release::verify(
            &key,
            format!("{sha}  {asset}\n").as_bytes(),
            &signature,
            &keys()
        )
        .is_err()
    );
}

// Public half of the deterministic TEST-ONLY Ed25519 PKCS#8 v1 fixture key; never a production key.
const CONTRACT_TEST_PUB: &str = "Y+BMn/yBRxa189nrN89tOG/VIDZao6Fp2UFIsn+qNaQ=";

struct BuildFixture {
    channel_tag: &'static str,
    dated_tag: Option<&'static str>,
    channel: Channel,
    mc: &'static str,
    title: &'static str,
    build: &'static str,
    branch: &'static str,
    commit: &'static str,
    protocol: u32,
    sums: &'static str,
    sig: &'static str,
    v2_sig: &'static str,
}

struct StableFixture {
    tag: &'static str,
    mc: &'static str,
    commit: &'static str,
    protocol: u32,
    sums: &'static str,
    sig: &'static str,
    v2_sig: &'static str,
}

struct SdkFixture {
    mc: &'static str,
    commit: &'static str,
    sums: &'static str,
    sig: &'static str,
}

struct DistinctDateNightlyFixture {
    channel_tag: &'static str,
    dated_tag: &'static str,
    mc: &'static str,
    title: &'static str,
    build: &'static str,
    branch: &'static str,
    commit: &'static str,
    protocol: u32,
    sdk_date: &'static str,
    sums: &'static str,
    sig: &'static str,
    v2_sig: &'static str,
}

// sdk.json build.date is the commit's UTC date; Nightly release tags/titles/build IDs use the run's UTC date.
const NIGHTLY_264_DISTINCT_DATE: DistinctDateNightlyFixture = DistinctDateNightlyFixture {
    channel_tag: "nightly-26.4",
    dated_tag: "nightly-26.4-2026-12-20",
    mc: "26.4",
    title: "Nightly 26.4 2026-12-20 · 1a2b3c4",
    build: "nightly-26.4-2026-12-20-1a2b3c4",
    branch: "nightly/26.4",
    commit: "1a2b3c4000000000000000000000000000000002",
    protocol: 778,
    sdk_date: "2026-12-19",
    sums: "1242d5b462a0bb39f4e36cba87ae065dd48f9ca8540fbe20413218f31907f579  sunrise-linux-x86_64.tar.gz\nc4fdb48ee1474848e0bfd9a25cea017ea818447ef3368d7e95d08cf3aa093e81  sunrise-release.json\ne41ee54c8836a07d43c13fa1c02ed0b5bf909d86ed4a920cf069fec1341a858a  sdk.json\n",
    sig: "qMjLQXTYykoiF45p1kn46pPrGEDKEJLSHGjsnIQsGJD81Pxhc6tFaxXrcqReAvKL487SbGZqqFNeGBz6ipACAg==",
    v2_sig: "f2XZMVWUVmpcKi4cLeBP/8Y9Jw1tGX94kLVKWr0BWbjzb1NbmycDttvwRdPleyz7qlAAIGQeAEiYKUusxzj8AA==",
};

const STABLE_FIXTURES: [StableFixture; 3] = [
    StableFixture {
        tag: "26.3-0.1.0",
        mc: "26.3",
        commit: "0c02067000000000000000000000000000000001",
        protocol: 777,
        sums: "876f4fed59d96ad3c65251e448554b6b4c010d6feac073e30c66950b5913fa09  sunrise-linux-x86_64.tar.gz\n04b272411e727edc38caf9005606e5a5dc50cb2b56e051cc077d443d1bf21d84  sunrise-release.json\n",
        sig: "ZppBuInHfvnfnieu7MZ1YVhe+H4PMYYBflGzXkSjuy5VtaiPs80m18jA+zGp27qh2rF2Nr2ET2DnYHs3vis7DA==",
        v2_sig: "ZppBuInHfvnfnieu7MZ1YVhe+H4PMYYBflGzXkSjuy5VtaiPs80m18jA+zGp27qh2rF2Nr2ET2DnYHs3vis7DA==",
    },
    StableFixture {
        tag: "26.4-0.1.0",
        mc: "26.4",
        commit: "1a2b3c4000000000000000000000000000000002",
        protocol: 778,
        sums: "659afcfd04c097fc578005dcc6d02f2a0842630503d2c56f593112f1be3c5be4  sunrise-linux-x86_64.tar.gz\ncb8340af89cab2b0e9dd96f131e4f4415416714f79b3d1db83583f42126337e6  sunrise-release.json\n",
        sig: "IKTFGjmgOMsfyFNzWpe6n3SOyMUSF6FyZ85IpIrVoHZncfEcW04tFQF0Nx9c/NvYU5miTD6Gx+pOXFG1P0yxBg==",
        v2_sig: "IKTFGjmgOMsfyFNzWpe6n3SOyMUSF6FyZ85IpIrVoHZncfEcW04tFQF0Nx9c/NvYU5miTD6Gx+pOXFG1P0yxBg==",
    },
    StableFixture {
        tag: "26.4.1-0.1.0",
        mc: "26.4.1",
        commit: "2b3c4d5000000000000000000000000000000003",
        protocol: 779,
        sums: "ae3dc7282bbeaf4c45ae7e1e0c89ca5927cb11edc27f830c3fe31e0cb38e1a09  sunrise-linux-x86_64.tar.gz\n8080d43551fef26e874675a1222fdc039a02b3eb3eb7e3d4ec42cb78f0dcd41b  sunrise-release.json\n",
        sig: "fj7lI1iBSRcIWmTi7+4yjg9HpJjqVKbvaKHeeB/8eJAyBLJyM1A2nM/TE2PQe5lSUSIdvNIhUrr8CPPlmRuvDg==",
        v2_sig: "fj7lI1iBSRcIWmTi7+4yjg9HpJjqVKbvaKHeeB/8eJAyBLJyM1A2nM/TE2PQe5lSUSIdvNIhUrr8CPPlmRuvDg==",
    },
];

const BUILD_FIXTURES: [BuildFixture; 8] = [
    BuildFixture {
        channel_tag: "nightly",
        dated_tag: Some("nightly-2026-12-20"),
        channel: Channel::Nightly,
        mc: "26.3",
        title: "Nightly 2026-12-20 · 0c02067",
        build: "nightly-2026-12-20-0c02067",
        branch: "main",
        commit: "0c02067000000000000000000000000000000001",
        protocol: 777,
        sums: "88ea0c2e2848244e303ed078aedf7ae47805b2fb27823d19a6ef1268a1c77a0b  sunrise-linux-x86_64.tar.gz\n8d5c82d0bd6fbd4622248e30116fe255e443d55c6d6ccb823942e7966aff1ec7  sunrise-release.json\n",
        sig: "RnELPIXy8Ps7Bgny2BqWnTEwNjAtzaF+oKRMAfIsuafG5+jX9KxeIVlEkyzp1ev/ePgo8SpJUYFjBrSRmbJaDg==",
        v2_sig: "D6CAWLdM0Cr9qda67CcX4LLcqh5g5IYGN9pfWuRUZrqDcx3c0fuJ5hUEr8MsL8h3Hn2Svz6BZjn/f1fAsijZBA==",
    },
    BuildFixture {
        channel_tag: "nightly-26.3",
        dated_tag: Some("nightly-26.3-2026-12-20"),
        channel: Channel::Nightly,
        mc: "26.3",
        title: "Nightly 26.3 2026-12-20 · 0c02067",
        build: "nightly-26.3-2026-12-20-0c02067",
        branch: "nightly/26.3",
        commit: "0c02067000000000000000000000000000000001",
        protocol: 777,
        sums: "166d6be232f138483bfe73dd98de79ad9cfb1543d3f096512964e5b69dfec142  sunrise-linux-x86_64.tar.gz\nc4a031fde036f4c44ef0221f561754d4bc32ab8c3a3a71359c643de7880b9bfc  sunrise-release.json\n",
        sig: "OcbPGs/QpKxww8UKsJerASe+FemqBXstjjMO0eTlDrKauWMyJtu3HMVBwhX/a+kaKowwZmakLuWYGPi1Nxe1Aw==",
        v2_sig: "r9P/EUKhhg4whLogmx2ZqdaHw3dJHob9U1/3hnuo9dAve2smyGiXdXb7LuNfhTYsJU6tEjEOdtO1gH3QdcHQBQ==",
    },
    BuildFixture {
        channel_tag: "nightly-26.4",
        dated_tag: Some("nightly-26.4-2026-12-20"),
        channel: Channel::Nightly,
        mc: "26.4",
        title: "Nightly 26.4 2026-12-20 · 1a2b3c4",
        build: "nightly-26.4-2026-12-20-1a2b3c4",
        branch: "nightly/26.4",
        commit: "1a2b3c4000000000000000000000000000000002",
        protocol: 778,
        sums: "1242d5b462a0bb39f4e36cba87ae065dd48f9ca8540fbe20413218f31907f579  sunrise-linux-x86_64.tar.gz\nc4fdb48ee1474848e0bfd9a25cea017ea818447ef3368d7e95d08cf3aa093e81  sunrise-release.json\n",
        sig: "/1Hj3kM5bhr/Bhs1Y0ubDsFZgKnVzDFlbCv/O5oAEahmBOlLpRYJS76y4e//Pp1CBojnEISK/K7PKeJxZXgfBw==",
        v2_sig: "rMAPyBN9dq9MiXii/pZZNv5Wz8+Hv9vqudDm9/8Ksrmei1hK5i8ALqCH2cKMc11vz1Altm5FDZIM0+F6QV1YCQ==",
    },
    BuildFixture {
        channel_tag: "nightly-26.4.1",
        dated_tag: Some("nightly-26.4.1-2026-12-20"),
        channel: Channel::Nightly,
        mc: "26.4.1",
        title: "Nightly 26.4.1 2026-12-20 · 2b3c4d5",
        build: "nightly-26.4.1-2026-12-20-2b3c4d5",
        branch: "nightly/26.4.1",
        commit: "2b3c4d5000000000000000000000000000000003",
        protocol: 779,
        sums: "b850cf025fd2ffc25119a9c3fd4a0253e9bd4c184ac7b0d6ac4105e589721051  sunrise-linux-x86_64.tar.gz\nc8e412d53a74bd2c7ebbb01f0d723caf631f347e5f5f02d9d6bda4d0b2b11b35  sunrise-release.json\n",
        sig: "gU8fXCcbZgc9ZbLKIdPDkDlbKVO7rd08LPXQ3CTQd4p4PkZ+Bifs+elz206gGYkZsoHmEWok4e5iK2jvO+/IAA==",
        v2_sig: "0YdztkMcAHhzow4agvbBe3ocj23CH3WAjs8QVeWwhAQa0t26UeHKSs2gAPZ3mLU0PrpwffhV+FqvD01/J4xZBA==",
    },
    BuildFixture {
        channel_tag: "dev",
        dated_tag: None,
        channel: Channel::Dev,
        mc: "26.3",
        title: "Dev 2026-12-20 · 0c02067",
        build: "dev-2026-12-20-0c02067",
        branch: "main",
        commit: "0c02067000000000000000000000000000000001",
        protocol: 777,
        sums: "e3641f75d11d70c285afc78504b3c47ad79a97d5971be2808e898e3ea7b18d0c  sunrise-linux-x86_64.tar.gz\na31beb65b1c51365ad5b70126fdb8617e0e846b20050f4d2d490a697e74a8103  sunrise-release.json\n",
        sig: "wQCmc8xjEi7sBewr96dGFJUzqndPmPjo+YSe0PTV7xcudbZAH55VzfbYxGlneeHDdtw+RJxJ2j8iS5XGQCr1DA==",
        v2_sig: "aFT+RHDp+T/ZG/MHv1piY3+uxtxbfkG2UvjIZrnsWhY/11BtgFAS5CBErmmWHhb1L7ypL8ZAfJwo3RKGwbyeAg==",
    },
    BuildFixture {
        channel_tag: "dev-26.3",
        dated_tag: None,
        channel: Channel::Dev,
        mc: "26.3",
        title: "Dev 26.3 2026-12-20 · 0c02067",
        build: "dev-26.3-2026-12-20-0c02067",
        branch: "dev/26.3",
        commit: "0c02067000000000000000000000000000000001",
        protocol: 777,
        sums: "1016758ca05ee265ec8bcb1b064e6687c32f7f91a178f904a4188af6455afcfd  sunrise-linux-x86_64.tar.gz\n5d0839114db880d6cb38ed1975c21fdad38fc05032536da0ec648476fd3bab1a  sunrise-release.json\n",
        sig: "wrpNRY5Va4ukvc681QG44zCpuCRuutB0DeJ7elaCTePfAJf8vkktWte8sikgpV7t6XEoHjmU2K8OV4VmpsUtCw==",
        v2_sig: "D+rK0bBJaO0ENkAhq3e5BXq8lu7umcoYYoYdeOH2bUF5fviXwLL3HXfFdMUyhlQPzXlZwDb8HnB/9bq71XpWCQ==",
    },
    BuildFixture {
        channel_tag: "dev-26.4",
        dated_tag: None,
        channel: Channel::Dev,
        mc: "26.4",
        title: "Dev 26.4 2026-12-20 · 1a2b3c4",
        build: "dev-26.4-2026-12-20-1a2b3c4",
        branch: "dev/26.4",
        commit: "1a2b3c4000000000000000000000000000000002",
        protocol: 778,
        sums: "a39a9bfb3348d4e5706fa79a542429a2a5b7258ca44adc96eb637900fef710a9  sunrise-linux-x86_64.tar.gz\n1198535ec9c4a630df1ca51dcbcced5c08b1c26a19192bd5b7f745fb9b55327d  sunrise-release.json\n",
        sig: "NBHZIej0WjRzP/uyxEmuvHgBFhn3+pAV75waEMNbZjINtl2B7jRrZHGJTSiES4dKTkRz0BfyQxc3v31s7lHdAw==",
        v2_sig: "4l3mnJ/ICZRWFlQ70SNSCTnelm45SpCQ2TZkTzU3OKGmxdT4yg9FeBFo0KojMvY7OclTbJxtFX2jJwjwMoCDDw==",
    },
    BuildFixture {
        channel_tag: "dev-26.4.1",
        dated_tag: None,
        channel: Channel::Dev,
        mc: "26.4.1",
        title: "Dev 26.4.1 2026-12-20 · 2b3c4d5",
        build: "dev-26.4.1-2026-12-20-2b3c4d5",
        branch: "dev/26.4.1",
        commit: "2b3c4d5000000000000000000000000000000003",
        protocol: 779,
        sums: "123e2cd4b4b77bb774bbff3075b6d5af4bcc8bdc16f718f926b0f2a83e6b5c64  sunrise-linux-x86_64.tar.gz\nbb86b7fc38b739a0303b4ecc1550c5f9f7ccaabb1915aee025f06bcd5ac95ed1  sunrise-release.json\n",
        sig: "/l6TRVtczah+BAcuKbNI53N/7pFJhDClGOZAr9o92eh2upa43xTlt8GigPK+MiULyCfdCQC4PmpfqcrpSKXvAg==",
        v2_sig: "H1c1+89Z5hD9ZQ7NFrL2KvyHrl/A5ayYeScDcU6dxU0guE6Z5U08NR8iFARO7J+SKUXjCWhyJh5TvJh6fH94DQ==",
    },
];

const SDK_FIXTURES: [SdkFixture; 3] = [
    SdkFixture {
        mc: "26.3",
        commit: "0c02067000000000000000000000000000000001",
        sums: "b02aede4fcf9a1e0e5c1568ff95ddd5b79d1f8b99f60244aa8109b30acb1d0e4  sdk.json\n",
        sig: "ExZXLCspq/D8ovQ3+yA1QANd5JJ8kPeqp7JhMhL8K0Oo1/fkMSAANxQOlKJfpz1qvg4GHHgHjOD3Mn+3aiwCDg==",
    },
    SdkFixture {
        mc: "26.4",
        commit: "1a2b3c4000000000000000000000000000000002",
        sums: "b8fe303f9bc6e838706563041d3ee8b16faceeb86a4258928f8e862f7d72e17a  sdk.json\n",
        sig: "XAACIkEoDHXn7Ks4wUElllJ4ZSwVwc1BV/WqRM7yLctZr+Fi8A9iuvpm+3G2b3v1j79g4BgNmQrVy5JPaMAIDg==",
    },
    SdkFixture {
        mc: "26.4.1",
        commit: "2b3c4d5000000000000000000000000000000003",
        sums: "a3eaee61c7fa3a5a3e018f91217b0ccb3ae1f546a5ea6833c5d6e67cd6e76341  sdk.json\n",
        sig: "xrf9fiTuTfN0t9PvqCDrZty3sNroYkok/K5Byl/no86oWixL8YTczDOP6pD0FsIz1hirxs6U5x9St2+cG3k/Bg==",
    },
];

fn contract_keys() -> Vec<PublicKey> {
    release::parse_keys(CONTRACT_TEST_PUB).unwrap()
}

fn fixture_release_json(
    channel: &str,
    build: &str,
    commit: &str,
    mc: &str,
    protocol: u32,
    branch: &str,
) -> String {
    format!(
        "{{\n  \"contract\": 1,\n  \"launcher_min\": \"1.0.0\",\n  \"channel\": \"{channel}\",\n  \"build\": \"{build}\",\n  \"commit\": \"{commit}\",\n  \"version_id\": \"{mc}\",\n  \"vanilla\": \"{mc}\",\n  \"protocol\": {protocol},\n  \"java_major\": 25,\n  \"rust\": \"1.99.1\",\n  \"branch\": \"{branch}\"\n}}\n"
    )
}

fn fixture_sdk_json(commit: &str, mc: &str) -> String {
    fixture_sdk_json_dated(commit, mc, "2026-12-20")
}

fn fixture_sdk_json_dated(commit: &str, mc: &str, date: &str) -> String {
    format!(
        r#"{{
  "schema": 1,
  "build": {{
    "commit": "{commit}",
    "game": "{mc}",
    "date": "{date}"
  }},
  "package_format": 6,
  "toolchain": {{
    "rust": "1.99.1"
  }},
  "content_api": "0.2",
  "surface": {{
    "hash": "abababababababababababababababab"
  }},
  "mixins": {{
    "rev": "e59da9094f0c2fdda6c627fe9eff22dec6a906f0",
    "patch": "0000000000000000000000000000000000000000000000000000000000000000"
  }},
  "assets": {{}},
  "inputs": {{
    "routes": {{
      "package": {{
        "program": [
          "sunrise-ctl",
          "sunrise-prepare",
          "sunrise-server",
          "sunrise-port-pack"
        ],
        "checkout": [
          "exporters/manifest.json"
        ]
      }},
      "package-server": {{
        "program": [
          "sunrise-prepare",
          "sunrise-server"
        ],
        "checkout": [
          "exporters/manifest.json"
        ]
      }},
      "api": {{
        "sdk": [
          "runtime",
          "api"
        ]
      }},
      "engine": {{
        "sdk": [
          "runtime",
          "api",
          "engine"
        ]
      }},
      "tool": {{
        "sdk": [
          "tool"
        ]
      }}
    }},
    "how": {{
      "sunrise-ctl": "cargo build PROFILE -p sunrise-client-lib --bin sunrise-ctl",
      "sunrise-prepare": "cargo build PROFILE -p sunrise-prepare",
      "sunrise-server": "cargo build PROFILE -p sunrise-server",
      "sunrise-port-pack": "cargo build PROFILE -p sunrise-port-pack",
      "exporters/manifest.json": "sunrise-prepare compile-exporters --root CHECKOUT, then copy its server, client and manifest.json into CHECKOUT/exporters/",
      "runtime": "the SDK release of the game's exact commit",
      "api": "the SDK release of the game's exact commit",
      "engine": "the SDK release of the game's exact commit",
      "tool": "the SDK release of the game's exact commit"
    }},
    "members": {{
      "runtime": [
        "sunrise-prebuilt.json",
        "bin/@program:sunrise-client",
        "deps/@dylib:sunrise_mod_host",
        "deps/@dylib:mod_api",
        "deps/@dylib:mod_vocab"
      ],
      "api": [
        "native_mod_entry.rs.template",
        "internals.json",
        "loops.json",
        "deps/@rmeta:mod_api"
      ]
    }}
  }}
}}
"#
    )
}

#[test]
fn contract_fixtures_verify_all_formats_across_mc_lines() {
    let keys = contract_keys();
    for f in &STABLE_FIXTURES {
        let payload = format!("sunrise-fixture-linux-{}\n", f.tag);
        let rel = fixture_release_json(
            "stable",
            f.tag,
            f.commit,
            f.mc,
            f.protocol,
            &format!("release/{}", f.mc),
        );
        let linux_sha = release::sha256_hex(payload.as_bytes());
        let rel_sha = release::sha256_hex(rel.as_bytes());
        assert_eq!(f.sig, f.v2_sig, "{}", f.tag);
        assert_eq!(release::tag_game_line(f.tag), Some(f.mc), "{}", f.tag);
        assert!(release::check_game_version(f.tag, f.mc, f.mc).is_ok());
        assert_eq!(
            release::signed_digest(f.tag, LINUX, Some(f.sums.as_bytes()), Some(f.sig), &keys),
            Ok(linux_sha),
            "{}",
            f.tag
        );
        assert_eq!(
            release::signed_digest(
                f.tag,
                release::RELEASE_FILE,
                Some(f.sums.as_bytes()),
                Some(f.v2_sig),
                &keys
            ),
            Ok(rel_sha),
            "{}",
            f.tag
        );
    }

    for f in &BUILD_FIXTURES {
        let payload = format!("sunrise-fixture-linux-{}\n", f.build);
        let rel = fixture_release_json(
            f.channel.tag(),
            f.build,
            f.commit,
            f.mc,
            f.protocol,
            f.branch,
        );
        let linux_sha = release::sha256_hex(payload.as_bytes());
        let rel_sha = release::sha256_hex(rel.as_bytes());
        let parsed = release::parse_build(f.channel, f.build).unwrap();
        assert_eq!(parsed.game_line(), f.mc, "{}", f.build);
        assert_eq!(release::tag_game_line(f.build), Some(f.mc), "{}", f.build);
        assert_eq!(
            release::tag_game_line(f.channel_tag),
            Some(f.mc),
            "{}",
            f.channel_tag
        );
        assert_eq!(
            release::channel_tag_for(f.channel, parsed.game),
            f.channel_tag,
            "{}",
            f.build
        );
        assert_eq!(
            release::parse_channel_tag(f.channel_tag),
            Some((f.channel, parsed.game)),
            "{}",
            f.channel_tag
        );
        assert_eq!(
            release::build_title_version(f.channel, f.title).as_deref(),
            Some(f.build),
            "{}",
            f.title
        );
        if f.channel == Channel::Nightly {
            assert_eq!(
                release::nightly_version(f.title, "2026-12-20T00:00:00Z"),
                f.build
            );
            assert_eq!(release::nightly_date(f.build), Some("2026-12-20"));
            let rolling = release::parse_nightly_tag(f.channel_tag).unwrap();
            assert_eq!(rolling.game_line(), f.mc);
            assert_eq!(rolling.date, None);
            let dated_tag = f.dated_tag.unwrap();
            let dated = release::parse_nightly_tag(dated_tag).unwrap();
            assert_eq!(dated.game_line(), f.mc);
            assert_eq!(dated.date, Some("2026-12-20"));
            assert_eq!(release::tag_game_line(dated_tag), Some(f.mc));
            assert_eq!(release::nightly_date(dated_tag), Some("2026-12-20"));
        }
        assert!(release::verify(f.channel_tag, f.sums.as_bytes(), f.sig, &keys).is_ok());
        assert_eq!(
            release::build_digest(
                f.channel,
                f.build,
                LINUX,
                Some(f.sums.as_bytes()),
                Some(f.v2_sig),
                &keys
            ),
            Ok(linux_sha),
            "{}",
            f.build
        );
        assert_eq!(
            release::build_digest(
                f.channel,
                f.build,
                release::RELEASE_FILE,
                Some(f.sums.as_bytes()),
                Some(f.v2_sig),
                &keys
            ),
            Ok(rel_sha),
            "{}",
            f.build
        );
    }

    for f in &SDK_FIXTURES {
        let sdk_json = fixture_sdk_json(f.commit, f.mc);
        assert_eq!(
            release::sdk_digest(
                f.commit,
                "sdk.json",
                Some(f.sums.as_bytes()),
                Some(f.sig),
                &keys
            ),
            Ok(release::sha256_hex(sdk_json.as_bytes())),
            "sdk-{}",
            f.mc
        );
        assert!(release::is_game_version(f.mc));
    }

    let d = &NIGHTLY_264_DISTINCT_DATE;
    let payload = format!("sunrise-fixture-linux-{}\n", d.build);
    let rel = fixture_release_json("nightly", d.build, d.commit, d.mc, d.protocol, d.branch);
    let sdk_json = fixture_sdk_json_dated(d.commit, d.mc, d.sdk_date);
    assert!(sdk_json.contains("\"date\": \"2026-12-19\""));
    assert!(rel.contains("\"build\": \"nightly-26.4-2026-12-20-1a2b3c4\""));
    assert_eq!(release::nightly_date(d.build), Some("2026-12-20"));
    assert_eq!(
        release::parse_nightly_tag(d.dated_tag).and_then(|t| t.date),
        Some("2026-12-20")
    );
    assert_eq!(
        release::build_title_version(Channel::Nightly, d.title).as_deref(),
        Some(d.build)
    );
    assert!(release::verify(d.channel_tag, d.sums.as_bytes(), d.sig, &keys).is_ok());
    for (asset, bytes) in [
        (LINUX, payload.as_bytes()),
        (release::RELEASE_FILE, rel.as_bytes()),
        ("sdk.json", sdk_json.as_bytes()),
    ] {
        assert_eq!(
            release::build_digest(
                Channel::Nightly,
                d.build,
                asset,
                Some(d.sums.as_bytes()),
                Some(d.v2_sig),
                &keys
            ),
            Ok(release::sha256_hex(bytes)),
            "{asset}"
        );
    }
    assert!(
        release::build_digest(
            Channel::Nightly,
            "nightly-26.4-2026-12-19-1a2b3c4",
            LINUX,
            Some(d.sums.as_bytes()),
            Some(d.v2_sig),
            &keys
        )
        .is_err()
    );
}

#[test]
fn contract_fixtures_refuse_cross_version_cross_channel_and_channel_only_replay() {
    let keys = contract_keys();
    // Cross-version stable replay.
    assert!(
        release::signed_digest(
            STABLE_FIXTURES[1].tag,
            LINUX,
            Some(STABLE_FIXTURES[0].sums.as_bytes()),
            Some(STABLE_FIXTURES[0].sig),
            &keys
        )
        .is_err()
    );
    assert!(
        release::signed_digest(
            STABLE_FIXTURES[2].tag,
            LINUX,
            Some(STABLE_FIXTURES[1].sums.as_bytes()),
            Some(STABLE_FIXTURES[1].sig),
            &keys
        )
        .is_err()
    );

    // Every build fixture refuses its channel-only `.sig`, the wrong channel, and `signed_digest`.
    for f in &BUILD_FIXTURES {
        let other = match f.channel {
            Channel::Nightly => Channel::Dev,
            Channel::Dev => Channel::Nightly,
        };
        assert!(
            release::build_digest(
                f.channel,
                f.build,
                LINUX,
                Some(f.sums.as_bytes()),
                Some(f.sig),
                &keys
            )
            .is_err(),
            "channel-only sig accepted for {}",
            f.build
        );
        assert!(
            release::build_digest(
                other,
                f.build,
                LINUX,
                Some(f.sums.as_bytes()),
                Some(f.v2_sig),
                &keys
            )
            .is_err(),
            "cross-channel build accepted for {}",
            f.build
        );
        assert!(
            release::signed_digest(
                f.channel_tag,
                LINUX,
                Some(f.sums.as_bytes()),
                Some(f.sig),
                &keys
            )
            .is_err(),
            "signed_digest accepted {}",
            f.channel_tag
        );
        assert!(
            release::signed_digest(
                f.build,
                LINUX,
                Some(f.sums.as_bytes()),
                Some(f.v2_sig),
                &keys
            )
            .is_err(),
            "signed_digest accepted {}",
            f.build
        );
    }

    // Cross-version Nightly and Dev replay (legacy vs 26.3 vs 26.4 vs 26.4.1).
    let [
        n_legacy,
        n_263,
        n_264,
        n_2641,
        d_legacy,
        d_263,
        d_264,
        d_2641,
    ] = &BUILD_FIXTURES;
    for (target, source) in [
        (n_263, n_legacy),
        (n_legacy, n_263),
        (n_264, n_263),
        (n_2641, n_264),
        (d_263, d_legacy),
        (d_264, d_263),
        (d_2641, d_264),
        (n_264, d_264),
        (d_264, n_264),
    ] {
        assert!(
            release::build_digest(
                target.channel,
                target.build,
                LINUX,
                Some(source.sums.as_bytes()),
                Some(source.v2_sig),
                &keys
            )
            .is_err(),
            "{} accepted {} v2 sig",
            target.build,
            source.build
        );
        assert!(
            release::verify(
                target.channel_tag,
                source.sums.as_bytes(),
                source.sig,
                &keys
            )
            .is_err(),
            "{} accepted {} channel sig",
            target.channel_tag,
            source.channel_tag
        );
    }

    // Cross-version SDK replay and game-release confusion.
    for (i, target) in SDK_FIXTURES.iter().enumerate() {
        let other = &SDK_FIXTURES[(i + 1) % SDK_FIXTURES.len()];
        assert!(
            release::sdk_digest(
                target.commit,
                "sdk.json",
                Some(other.sums.as_bytes()),
                Some(other.sig),
                &keys
            )
            .is_err()
        );
        assert!(
            release::signed_digest(
                &format!("{}{}", release::SDK_PREFIX, target.commit),
                "sdk.json",
                Some(target.sums.as_bytes()),
                Some(target.sig),
                &keys
            )
            .is_err()
        );
    }

    assert!(release::check_game_version("nightly-26.4", "26.4", "26.3").is_err());
    assert!(release::check_game_version("26.4.1-0.1.0", "26.4.1", "26.4").is_err());
}
