use super::*;
use crate::{noise::PerlinNoise, random::LegacyRandom};

#[test]
fn tail_writes_follow_the_selected_bulk_sampler() {
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([2, 3, 2], [-3, -4, -5], [1, 2, 1]).unwrap();
    let mut buffer = vec![17.0; volume.size() + 2];
    ConstantSampler(-0.0)
        .sample_volume(&mut context, &mut buffer, volume)
        .unwrap();
    assert!(buffer.iter().all(|v| v.to_bits() == (-0.0_f32).to_bits()));
    GradientSampler::new(Axis::Y, TilingMode::ClampToEdge, -4, 0, -1.0, 1.0)
        .sample_volume(&mut context, &mut buffer, volume)
        .unwrap();
    assert_eq!(&buffer[..3], &[-1.0, 0.0, 1.0]);
    assert_eq!(buffer[volume.size()].to_bits(), (-0.0_f32).to_bits());
    let noise = NoiseSampler {
        noise: Arc::new(PerlinNoise::new(&mut LegacyRandom::new(0))),
        xz_scale: 0.1,
        y_scale: 0.2,
    };
    noise
        .sample_volume(&mut context, &mut buffer, volume)
        .unwrap();
    assert!(buffer[volume.size()..].iter().all(|v| v.to_bits() == 0));
}

#[test]
fn invalid_buffer_is_rejected_before_child_evaluation() {
    let volume = DensityVolume::new([1, 2, 1], [0; 3], [1; 3]).unwrap();
    let mut context = SamplerContext::default();
    let mut buffer = [19.0];
    let gradient = GradientSampler::new(Axis::X, TilingMode::Repeat, 0, 0, 1.0, 2.0);
    assert_eq!(
        gradient.sample_volume(&mut context, &mut buffer, volume),
        Err(SampleError::Volume(DensityError::BufferTooShort))
    );
    assert_eq!(buffer, [19.0]);
}

#[test]
fn scratch_returns_to_context_after_nested_sampling_errors() {
    let mut context = SamplerContext::default();
    let error = context.with_buffer(16, |context, _| {
        context.with_buffer(32, |_, _| Err::<(), _>(SampleError::ZeroGradientPeriod))
    });
    assert_eq!(error, Err(SampleError::ZeroGradientPeriod));
    assert_eq!(context.scratch.len(), 2);
    context
        .with_buffer(8, |context, outer| {
            outer.fill(17.0);
            context.with_buffer(8, |_, inner| {
                inner.fill(29.0);
                Ok(())
            })?;
            assert!(outer.iter().all(|v| *v == 17.0));
            Ok(())
        })
        .unwrap();
    assert_eq!(context.scratch.len(), 2);
    context.clear_scratch();
    assert!(context.scratch.is_empty());
}

#[test]
fn scalar_shortcuts_and_bulk_arithmetic_keep_distinct_results() {
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([1; 3], [0; 3], [1; 3]).unwrap();
    let multiply = BinarySampler {
        left: Arc::new(ConstantSampler(-0.0)),
        right: Arc::new(ConstantSampler(f32::NAN)),
        operation: BinaryOp::Multiply,
    };
    assert_eq!(
        multiply
            .sample_value(&mut context, [0; 3])
            .unwrap()
            .to_bits(),
        0
    );
    let mut buffer = [17.0];
    multiply
        .sample_volume(&mut context, &mut buffer, volume)
        .unwrap();
    assert!(buffer[0].is_nan());
    let minimum = BinarySampler {
        left: Arc::new(ConstantSampler(0.0)),
        right: Arc::new(ConstantSampler(-0.0)),
        operation: BinaryOp::Minimum {
            right_min: f32::NEG_INFINITY,
        },
    };
    assert_eq!(
        minimum
            .sample_value(&mut context, [0; 3])
            .unwrap()
            .to_bits(),
        (-0.0_f32).to_bits()
    );
    minimum
        .sample_volume(&mut context, &mut buffer, volume)
        .unwrap();
    assert_eq!(buffer[0].to_bits(), 0);
}

#[test]
fn bulk_choice_evaluates_in_range_before_a_failing_selector() {
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([1; 3], [0; 3], [1; 3]).unwrap();
    let choice = RangeChoiceSampler {
        input: Arc::new(GradientSampler::new(
            Axis::X,
            TilingMode::Repeat,
            0,
            0,
            0.0,
            1.0,
        )),
        min_inclusive: 0.0,
        max_exclusive: 1.0,
        when_in_range: Arc::new(ConstantSampler(3.0)),
        when_out_of_range: Arc::new(ConstantSampler(7.0)),
    };
    let mut buffer = [19.0];
    assert_eq!(
        choice.sample_volume(&mut context, &mut buffer, volume),
        Err(SampleError::ZeroGradientPeriod)
    );
    assert_eq!(buffer, [3.0]);
    assert_eq!(context.scratch.len(), 1);
    let mut too_long = [19.0; 2];
    assert_eq!(
        choice.sample_volume(&mut context, &mut too_long, volume),
        Err(SampleError::ExactBufferSizeRequired)
    );
    assert_eq!(too_long, [19.0; 2]);
}

#[test]
fn bulk_choice_takes_each_value_from_its_branch_bit_for_bit() {
    /// One value per Y, whatever its bits.
    #[derive(Debug)]
    struct Column(Vec<f32>);
    impl DensitySampler for Column {
        fn sample_value(&self, _: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            Ok(self.0[p[1] as usize])
        }
    }
    // Zeros, the bounds below and their neighbours, infinities, quiet and signaling NaNs.
    let edges = [
        0,
        0x8000_0000,
        1,
        0xbf80_0000,
        0xbf80_0001,
        0xbf7f_ffff,
        0x3fc0_0000,
        0x3fbf_ffff,
        0x3fc0_0001,
        0x7f80_0000,
        0xff80_0000,
        0x7fc0_0000,
        0x7fa0_0001,
        0xffc0_1234,
    ]
    .map(f32::from_bits);
    // Long enough for a vectorized body and a tail; the three columns cycle at different
    // rates, so every selector meets every pair of branch values.
    let length = edges.len() * 15 * 13 + 3;
    let column = |step: usize| -> Vec<f32> { (0..length).map(|y| edges[y / step % 14]).collect() };
    let (selector, inside, outside) = (column(1), column(15), column(13));
    let volume = DensityVolume::new([1, length as i32, 1], [0; 3], [1; 3]).unwrap();
    let mut context = SamplerContext::default();
    for (min, max) in [
        (-1.0, 1.5),
        (-1000000.0, 1.5),
        (0.0, 0.0),
        (f32::NEG_INFINITY, f32::INFINITY),
        (f32::NAN, 1.5),
        (-1.0, f32::NAN),
    ] {
        let choice = RangeChoiceSampler {
            input: Arc::new(Column(selector.clone())),
            min_inclusive: min,
            max_exclusive: max,
            when_in_range: Arc::new(Column(inside.clone())),
            when_out_of_range: Arc::new(Column(outside.clone())),
        };
        let mut actual = vec![19.0; length];
        choice
            .sample_volume(&mut context, &mut actual, volume)
            .unwrap();
        for y in 0..length {
            let in_range = selector[y] >= min && selector[y] < max;
            let expected = if in_range { inside[y] } else { outside[y] };
            assert_eq!(
                actual[y].to_bits(),
                expected.to_bits(),
                "[{min}, {max}) at {y}: selector {:#x}",
                selector[y].to_bits()
            );
        }
    }
}

#[test]
fn interval_branch_errors_keep_selector_output_and_return_scratch() {
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([1; 3], [0; 3], [1; 3]).unwrap();
    let selector = IntervalSelectSampler::new(
        Arc::new(ConstantSampler(-3.0)),
        vec![0.0],
        vec![
            Arc::new(ConstantSampler(7.0)),
            Arc::new(GradientSampler::new(
                Axis::X,
                TilingMode::Repeat,
                0,
                0,
                0.0,
                1.0,
            )),
        ],
    )
    .unwrap();
    assert_eq!(selector.sample_value(&mut context, [0; 3]), Ok(7.0));
    let mut buffer = [19.0];
    assert_eq!(
        selector.sample_volume(&mut context, &mut buffer, volume),
        Err(SampleError::ZeroGradientPeriod)
    );
    assert_eq!(buffer, [-3.0]);
    assert_eq!(context.scratch.len(), 1);
    assert_eq!(context.scratch[0].len(), 2);
    assert!(IntervalSelectSampler::new(Arc::new(ConstantSampler(0.0)), vec![], vec![]).is_err());
}

#[test]
fn range_arithmetic_and_zero_equality_match_reference_special_cases() {
    let zero = Interval::exact(0.0).unwrap();
    assert_eq!(zero.multiply_range(Interval::INFINITE), zero);
    assert!(zero.reciprocal().is_nai());
    assert!(
        Interval::exact(f32::INFINITY)
            .unwrap()
            .add_range(Interval::exact(f32::NEG_INFINITY).unwrap())
            .is_nai()
    );
    let cached = Interval::new(-0.0, 1.0).unwrap();
    assert_eq!(cached.min().to_bits(), 0);
    let mixed_zero = Interval::new(-0.0, 0.0).unwrap();
    assert_eq!(mixed_zero, zero);
    assert_ne!(mixed_zero.java_hash_code(), zero.java_hash_code());
    assert_eq!(Interval::NAI, Interval::NAI);
    assert_eq!(
        Interval::encapsulating(&[Interval::NAI, cached]),
        Ok(cached)
    );
    assert_eq!(Interval::encapsulating(&[]), Err(IntervalError::EmptyInput));
}

#[test]
fn monotonic_mapping_skips_nai_and_rejects_nan_after_both_endpoints() {
    let mut calls = Vec::new();
    assert_eq!(
        Interval::NAI.map_monotonic(|v| {
            calls.push(v);
            v
        }),
        Ok(Interval::NAI)
    );
    assert!(calls.is_empty());
    assert_eq!(
        Interval::new(-1.0, 1.0).unwrap().map_monotonic(|v| {
            calls.push(v);
            v.sqrt()
        }),
        Err(IntervalError::NanMappedBound)
    );
    assert_eq!(calls, [-1.0, 1.0]);
    assert_eq!(
        Interval::exact(0.0)
            .unwrap()
            .lerp_values(f32::INFINITY, f32::NEG_INFINITY),
        Interval::exact(f32::INFINITY).unwrap()
    );
}

#[test]
fn shift_b_repeats_each_horizontal_sample_and_preserves_tail() {
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([2, 3, 4], [-17, -64, 32], [4, 8, 16]).unwrap();
    let source = Arc::new(PerlinNoise::new(&mut LegacyRandom::new(0)));
    let sampler = compile_shift_noise(source, ShiftNoiseKind::ShiftB);
    let mut buffer = vec![19.0; volume.size() + 2];
    sampler
        .sample_volume(&mut context, &mut buffer, volume)
        .unwrap();
    for column in buffer[..volume.size()].as_chunks::<3>().0 {
        assert!(column.iter().all(|v| v.to_bits() == column[0].to_bits()));
    }
    assert_eq!(&buffer[volume.size()..], &[19.0, 19.0]);
    assert_eq!(context.scratch.len(), 1);
    assert_eq!(context.scratch[0].len(), 8);
    let mut short = [23.0; 2];
    assert_eq!(
        sampler.sample_volume(&mut context, &mut short, volume),
        Err(SampleError::Volume(DensityError::BufferTooShort))
    );
    assert_eq!(short, [23.0; 2]);
}

#[test]
fn blended_fbm_work_bound_rejects_before_random_draws() {
    let mut random = LegacyRandom::new(0);
    let mut expected = random.clone();
    assert!(matches!(
        create_blended_fbm(&mut random, i32::MIN, 1.0, 1.0),
        Err(crate::noise::NoiseBuildError::TooManyOctaves)
    ));
    assert!(matches!(
        create_blended_fbm(&mut random, 1, 1.0, 1.0),
        Err(crate::noise::NoiseBuildError::PositiveLegacyOctaves)
    ));
    use crate::random::RandomSource;
    assert_eq!(random.next_long(), expected.next_long());
}

#[test]
fn volume_lookup_requires_exact_lattice_and_preserves_java_overflow() {
    let volume = DensityVolume::new([2, 3, 2], [i32::MAX, -64, 32], [4, 1, 4]).unwrap();
    assert_eq!(volume.index_of_block([i32::MIN + 3, -63, 36]), Some(10));
    assert_eq!(volume.index_of_block([i32::MIN, -64, 32]), None);
    let overflow = DensityVolume::new([2, 1, 1], [0; 3], [i32::MAX, 1, 1]).unwrap();
    assert_eq!(overflow.index_of_block([0; 3]), None);
}

#[test]
fn cache_returns_filled_failure_buffer_on_the_next_volume_request() {
    let mut context = SamplerContext::cached();
    let volume = DensityVolume::new([1; 3], [0; 3], [1; 3]).unwrap();
    let input = RangeChoiceSampler {
        input: Arc::new(GradientSampler::new(
            Axis::X,
            TilingMode::Repeat,
            0,
            0,
            0.0,
            1.0,
        )),
        min_inclusive: 0.0,
        max_exclusive: 1.0,
        when_in_range: Arc::new(ConstantSampler(7.0)),
        when_out_of_range: Arc::new(ConstantSampler(9.0)),
    };
    let cached = CachingDensitySampler::new(0, Arc::new(input)).unwrap();
    let mut buffer = [19.0];
    assert_eq!(
        cached.sample_volume(&mut context, &mut buffer, volume),
        Err(SampleError::ZeroGradientPeriod)
    );
    assert_eq!(buffer, [19.0]);
    cached
        .sample_volume(&mut context, &mut buffer, volume)
        .unwrap();
    assert_eq!(buffer, [7.0]);
    assert_eq!(cached.sample_value(&mut context, [0; 3]), Ok(7.0));
    context.clear_caches();
    assert_eq!(
        cached.sample_value(&mut context, [0; 3]),
        Err(SampleError::ZeroGradientPeriod)
    );
    assert!(matches!(
        CachingDensitySampler::new(65536, Arc::new(ConstantSampler(0.0))),
        Err(SampleError::CacheIdOutOfRange)
    ));
}

#[test]
fn slices_delegate_matching_volumes_and_isolate_reduced_child_failures() {
    let mut context = SamplerContext::default();
    let slice = SliceSampler {
        input: Arc::new(ConstantSampler(-0.0)),
        axes: SliceAxes::Xz { x: 7, z: 9 },
    };
    for (sizes, minimum, delegated) in [
        ([1, 2, 1], [7, -64, 9], true),
        ([1, 2, 1], [8, -64, 9], false),
        ([2, 2, 1], [7, -64, 9], false),
        ([1, 2, 2], [7, -64, 9], false),
    ] {
        let volume = DensityVolume::new(sizes, minimum, [4, 8, 16]).unwrap();
        let mut output = vec![19.0; volume.size() + 2];
        slice
            .sample_volume(&mut context, &mut output, volume)
            .unwrap();
        assert!(
            output[..volume.size()]
                .iter()
                .all(|v| v.to_bits() == (-0.0_f32).to_bits())
        );
        let expected_tail = if delegated { -0.0_f32 } else { 19.0 };
        assert!(
            output[volume.size()..]
                .iter()
                .all(|v| v.to_bits() == expected_tail.to_bits())
        );
    }
    let failing = SliceSampler {
        axes: SliceAxes::Y(3),
        input: Arc::new(RangeChoiceSampler {
            input: Arc::new(GradientSampler::new(
                Axis::X,
                TilingMode::Repeat,
                0,
                0,
                0.0,
                1.0,
            )),
            min_inclusive: 0.0,
            max_exclusive: 1.0,
            when_in_range: Arc::new(ConstantSampler(7.0)),
            when_out_of_range: Arc::new(ConstantSampler(9.0)),
        }),
    };
    for (y, expected) in [(2, 19.0), (3, 7.0)] {
        let volume = DensityVolume::new([1; 3], [0, y, 0], [4, 8, 16]).unwrap();
        let mut output = [19.0];
        assert_eq!(
            failing.sample_volume(&mut context, &mut output, volume),
            Err(SampleError::ZeroGradientPeriod)
        );
        assert_eq!(output, [expected]);
    }
    assert!(!context.scratch.is_empty());
}

#[test]
fn slices_preserve_reduced_volume_steps_in_cached_children() {
    let input = Arc::new(
        CachingDensitySampler::new(
            0,
            Arc::new(DistanceToPointSampler {
                point: [0; 3],
                metric: DistanceMetric::Manhattan,
            }),
        )
        .unwrap(),
    );
    let mut context = SamplerContext::cached();
    let slice = SliceSampler {
        input: input.clone(),
        axes: SliceAxes::X(7),
    };
    let volume = DensityVolume::new([3, 2, 2], [-17, -64, 32], [4, 8, 16]).unwrap();
    let mut output = vec![0.0; volume.size()];
    slice
        .sample_volume(&mut context, &mut output, volume)
        .unwrap();
    for z in 0..2 {
        for x in 0..3 {
            assert_eq!(
                &output[(x + z * 3) * 2..(x + z * 3) * 2 + 2],
                &[103.0 + z as f32 * 16.0, 95.0 + z as f32 * 16.0]
            );
        }
    }
    // The following matching request must hit the cached reduced descriptor.
    // A short logical output is still rejected before touching that child.
    let reduced = DensityVolume::new([1, 2, 2], [7, -64, 32], [4, 8, 16]).unwrap();
    let mut reduced_output = [0.0; 4];
    input
        .sample_volume(&mut context, &mut reduced_output, reduced)
        .unwrap();
    assert_eq!(reduced_output, [103.0, 95.0, 119.0, 111.0]);
    let mut short = [19.0];
    assert_eq!(
        slice.sample_volume(&mut context, &mut short, volume),
        Err(SampleError::Volume(DensityError::BufferTooShort))
    );
    assert_eq!(short, [19.0]);
}

#[test]
fn grid_interpolation_keeps_incremental_bulk_rounding() {
    let input = Arc::new(GradientSampler::new(
        Axis::Y,
        TilingMode::ClampToEdge,
        0,
        10,
        0.0,
        1.0,
    ));
    let sampler = InterpolatedSampler::new(input, 4, 10).unwrap();
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([1, 10, 1], [0; 3], [1; 3]).unwrap();
    let mut output = [19.0; 11];
    sampler
        .sample_volume(&mut context, &mut output, volume)
        .unwrap();
    assert_eq!(output[7].to_bits(), 0x3f333334);
    assert_eq!(
        sampler
            .sample_value(&mut context, [0, 7, 0])
            .unwrap()
            .to_bits(),
        0x3f333333
    );
    assert_eq!(output[10], 19.0);
    let strided = DensityVolume::new([1, 5, 1], [0; 3], [1, 2, 1]).unwrap();
    let mut selected = [0.0; 5];
    sampler
        .sample_volume(&mut context, &mut selected, strided)
        .unwrap();
    for (i, value) in selected.iter().enumerate() {
        assert_eq!(value.to_bits(), output[i * 2].to_bits());
    }
}

#[test]
fn grid_interpolation_uses_child_bulk_corners_and_preserves_aligned_delegation() {
    #[derive(Debug, Default)]
    struct Traced {
        volumes: std::sync::Mutex<Vec<DensityVolume>>,
        points: std::sync::Mutex<Vec<[i32; 3]>>,
    }
    impl DensitySampler for Traced {
        fn sample_value(
            &self,
            _: &mut SamplerContext,
            position: [i32; 3],
        ) -> Result<f32, SampleError> {
            self.points.lock().unwrap().push(position);
            Ok(-0.0)
        }
        fn sample_volume(
            &self,
            _: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.volumes.lock().unwrap().push(volume);
            buffer.fill(-0.0);
            Ok(())
        }
    }
    let traced = Arc::new(Traced::default());
    let sampler = InterpolatedSampler::new(traced.clone(), 4, 8).unwrap();
    let mut context = SamplerContext::default();
    assert_eq!(
        sampler
            .sample_value(&mut context, [-4, -8, 4])
            .unwrap()
            .to_bits(),
        (-0.0_f32).to_bits()
    );
    sampler.sample_value(&mut context, [-1, -1, -1]).unwrap();
    assert_eq!(*traced.points.lock().unwrap(), [[-4, -8, 4]]);
    assert_eq!(
        *traced.volumes.lock().unwrap(),
        [DensityVolume::new([2; 3], [-4, -8, -4], [4, 8, 4]).unwrap()]
    );
    let volume = DensityVolume::new([2, 1, 2], [-4, -8, 4], [4, 1, 4]).unwrap();
    let mut output = [19.0; 6];
    sampler
        .sample_volume(&mut context, &mut output, volume)
        .unwrap();
    assert!(output.iter().all(|v| v.to_bits() == (-0.0_f32).to_bits()));
    assert_eq!(traced.volumes.lock().unwrap()[1], volume);
    let distant = DensityVolume::new([16, 49, 16], [-8192, -64, -8192], [1024, 8, 1024]).unwrap();
    let mut output = vec![19.; distant.size()];
    sampler
        .sample_volume(&mut SamplerContext::sparse(), &mut output, distant)
        .unwrap();
    assert_eq!(
        traced.volumes.lock().unwrap()[2],
        distant,
        "far samples must not expand to a block-resolution bounding box"
    );
    let unaligned = DensityVolume::new([2; 3], [-5, -9, -7], [1024, 8, 1024]).unwrap();
    let mut output = [19.; 8];
    sampler
        .sample_volume(&mut SamplerContext::sparse(), &mut output, unaligned)
        .unwrap();
    assert!(output.iter().all(|&v| v == 0.));
    assert!(
        traced.volumes.lock().unwrap()[3..]
            .iter()
            .all(|v| v.size() == 8),
        "unaligned far points use bounded corner queries"
    );
    assert!(InterpolatedSampler::new(traced.clone(), 0, 8).is_err());
    assert!(InterpolatedSampler::new(traced, 4, -1).is_err());
}

#[test]
fn surface_search_fixes_upper_bound_y_and_visits_descending_cell_boundaries() {
    #[derive(Debug, Default)]
    struct DensityTrace(std::sync::Mutex<Vec<[i32; 3]>>);
    impl DensitySampler for DensityTrace {
        fn sample_value(
            &self,
            _: &mut SamplerContext,
            position: [i32; 3],
        ) -> Result<f32, SampleError> {
            self.0.lock().unwrap().push(position);
            Ok(match position[1] {
                12 => f32::NAN,
                8 => -0.0,
                _ => 1.0,
            })
        }
    }
    let density = Arc::new(DensityTrace::default());
    let upper = Arc::new(GradientSampler::new(
        Axis::Y,
        TilingMode::ClampToEdge,
        0,
        10,
        14.0,
        54.0,
    ));
    let sampler = compile_surface_search(density.clone(), upper, -64, 4).unwrap();
    assert_eq!(
        sampler.sample_value(&mut SamplerContext::default(), [7, 1000, -9]),
        Ok(4.0)
    );
    assert_eq!(
        *density.0.lock().unwrap(),
        [[7, 12, -9], [7, 8, -9], [7, 4, -9]]
    );
    density.0.lock().unwrap().clear();
    let shortcut =
        FindTopSurfaceSampler::new(density.clone(), Arc::new(ConstantSampler(-63.0)), -64, 8)
            .unwrap();
    assert_eq!(
        shortcut.sample_value(&mut SamplerContext::default(), [0; 3]),
        Ok(-64.0)
    );
    assert!(density.0.lock().unwrap().is_empty());
    let negative_infinity = FindTopSurfaceSampler::new(
        density.clone(),
        Arc::new(ConstantSampler(f32::NEG_INFINITY)),
        -64,
        1,
    )
    .unwrap();
    assert_eq!(
        negative_infinity.sample_value(&mut SamplerContext::default(), [0; 3]),
        Ok(-64.0)
    );
    assert!(density.0.lock().unwrap().is_empty());
}

#[test]
fn surface_bulk_preserves_upper_bound_writes_and_sliced_error_isolation() {
    #[derive(Debug)]
    struct FailSecondColumn;
    impl DensitySampler for FailSecondColumn {
        fn sample_value(
            &self,
            _: &mut SamplerContext,
            position: [i32; 3],
        ) -> Result<f32, SampleError> {
            if position[0] == 1 {
                Err(SampleError::ZeroGradientPeriod)
            } else {
                Ok(if position[1] <= 4 { 1.0 } else { 0.0 })
            }
        }
    }
    let raw = Arc::new(
        FindTopSurfaceSampler::new(
            Arc::new(FailSecondColumn),
            Arc::new(ConstantSampler(14.0)),
            -64,
            4,
        )
        .unwrap(),
    );
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([2, 1, 1], [0; 3], [1; 3]).unwrap();
    let mut output = [19.0; 3];
    assert_eq!(
        raw.sample_volume(&mut context, &mut output, volume),
        Err(SampleError::ZeroGradientPeriod)
    );
    assert_eq!(output, [4.0, 14.0, 14.0]);
    let volume = DensityVolume::new([2, 2, 1], [0; 3], [1; 3]).unwrap();
    let mut output = [19.0; 5];
    assert_eq!(
        raw.sample_volume(&mut context, &mut output, volume),
        Err(SampleError::SurfaceRequiresSingleLayer)
    );
    assert_eq!(output, [19.0; 5]);
    let sliced = SliceSampler {
        input: raw,
        axes: SliceAxes::Y(0),
    };
    assert_eq!(
        sliced.sample_volume(&mut context, &mut output, volume),
        Err(SampleError::ZeroGradientPeriod)
    );
    assert_eq!(output, [19.0; 5]);
    assert!(!context.scratch.is_empty());
}

#[test]
fn spline_coordinate_cache_retries_nan_scalars_but_reuses_nan_volumes() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Debug)]
    struct Counted {
        value: f32,
        scalar: AtomicUsize,
        bulk: AtomicUsize,
    }
    impl DensitySampler for Counted {
        fn sample_value(&self, _: &mut SamplerContext, _: [i32; 3]) -> Result<f32, SampleError> {
            self.scalar.fetch_add(1, Ordering::Relaxed);
            Ok(self.value)
        }
        fn sample_volume(
            &self,
            _: &mut SamplerContext,
            output: &mut [f32],
            _: DensityVolume,
        ) -> Result<(), SampleError> {
            self.bulk.fetch_add(1, Ordering::Relaxed);
            output.fill(self.value);
            Ok(())
        }
    }
    let inner = CubicSpline::multipoint(
        1,
        vec![SplinePoint {
            location: 0.0,
            derivative: -0.0,
            value: CubicSpline::Constant(7.0),
        }],
    )
    .unwrap();
    let root = CubicSpline::multipoint(
        1,
        vec![
            SplinePoint {
                location: -1.0,
                derivative: 0.0,
                value: inner.clone(),
            },
            SplinePoint {
                location: 1.0,
                derivative: 0.0,
                value: inner,
            },
        ],
    )
    .unwrap();
    for (value, scalar_calls) in [(0.0, 1), (f32::NAN, 2)] {
        let input = Arc::new(Counted {
            value,
            scalar: AtomicUsize::new(0),
            bulk: AtomicUsize::new(0),
        });
        let sampler =
            SplineSampler::new(&root, &[Arc::new(ConstantSampler(99.0)), input.clone()]).unwrap();
        assert_eq!(sampler.coordinate_count(), 1);
        let mut context = SamplerContext::default();
        assert_eq!(sampler.sample_value(&mut context, [0; 3]), Ok(7.0));
        assert_eq!(input.scalar.load(Ordering::Relaxed), scalar_calls);
        let volume = DensityVolume::new([2, 3, 2], [0; 3], [1; 3]).unwrap();
        let mut output = [19.0; 12];
        sampler
            .sample_volume(&mut context, &mut output, volume)
            .unwrap();
        assert_eq!(output, [7.0; 12]);
        assert_eq!(input.bulk.load(Ordering::Relaxed), 1);
        assert_eq!(input.scalar.load(Ordering::Relaxed), scalar_calls);
    }
    assert!(matches!(
        SplineSampler::new(&root, &[]),
        Err(SplineError::MissingCoordinate)
    ));
    assert!(matches!(
        CubicSpline::multipoint(0, vec![]),
        Err(SplineError::EmptyPoints)
    ));
}

#[test]
fn spline_lazy_branch_failure_preserves_completed_output_and_returns_scratch() {
    let fail = CubicSpline::multipoint(
        1,
        vec![SplinePoint {
            location: 0.0,
            derivative: 0.0,
            value: CubicSpline::Constant(11.0),
        }],
    )
    .unwrap();
    let root = CubicSpline::multipoint(
        0,
        vec![
            SplinePoint {
                location: -1.0,
                derivative: 0.0,
                value: CubicSpline::Constant(7.0),
            },
            SplinePoint {
                location: 1.0,
                derivative: 0.0,
                value: fail,
            },
        ],
    )
    .unwrap();
    let inputs: Vec<Arc<dyn DensitySampler>> = vec![
        Arc::new(GradientSampler::new(
            Axis::X,
            TilingMode::ClampToEdge,
            0,
            1,
            -2.0,
            0.0,
        )),
        Arc::new(GradientSampler::new(
            Axis::X,
            TilingMode::Repeat,
            0,
            0,
            0.0,
            1.0,
        )),
    ];
    let sampler = SplineSampler::new(&root, &inputs).unwrap();
    let mut context = SamplerContext::default();
    let volume = DensityVolume::new([2, 1, 1], [0; 3], [1; 3]).unwrap();
    let mut output = [19.0; 2];
    assert_eq!(
        sampler.sample_volume(&mut context, &mut output, volume),
        Err(SampleError::ZeroGradientPeriod)
    );
    assert_eq!(output, [7.0, 19.0]);
    assert_eq!(context.scratch.len(), 2);
    assert_eq!(sampler.sample_value(&mut context, [0; 3]), Ok(7.0));
}

#[test]
fn reset_retains_scratch_but_discards_graph_caches_and_world_bindings() {
    let binding = Arc::new(ConstantSampler(17.0));
    let lifetime = Arc::downgrade(&binding);
    let mut context = SamplerContext::cached()
        .with_world_fields(WorldFields::default().with_field(WorldField::Beardifier, binding));
    let cached = CachingDensitySampler::new(
        0,
        Arc::new(ContextBoundSampler::new(WorldField::Beardifier)),
    )
    .unwrap();
    let volume = DensityVolume::new([2; 3], [0; 3], [1; 3]).unwrap();
    let mut output = [0.0; 8];
    cached
        .sample_volume(&mut context, &mut output, volume)
        .unwrap();
    assert_eq!(output, [17.0; 8]);
    assert_eq!(cached.sample_value(&mut context, [9; 3]), Ok(17.0));
    context
        .with_buffer(128, |_, buffer| {
            buffer.fill(99.0);
            Ok(())
        })
        .unwrap();
    let allocation = context.scratch[0].as_ptr();
    let capacity = context.scratch[0].capacity();
    context.reset();
    assert!(lifetime.upgrade().is_none());
    assert!(
        context
            .caches
            .as_ref()
            .unwrap()
            .iter()
            .all(cache::CacheCell::is_cleared)
    );
    assert_eq!(context.scratch[0].as_ptr(), allocation);
    assert_eq!(context.scratch[0].capacity(), capacity);
    // Same coordinates and cache ID must resolve the new context's fallback.
    assert_eq!(cached.sample_value(&mut context, [9; 3]), Ok(0.0));
    cached
        .sample_volume(&mut context, &mut output, volume)
        .unwrap();
    assert_eq!(output, [0.0; 8]);
    // A different graph may reuse IDs without inheriting scalar/volume results.
    context.reset();
    let replacement = CachingDensitySampler::new(0, Arc::new(ConstantSampler(3.0))).unwrap();
    assert_eq!(replacement.sample_value(&mut context, [9; 3]), Ok(3.0));
    replacement
        .sample_volume(&mut context, &mut output, volume)
        .unwrap();
    assert_eq!(output, [3.0; 8]);
}

#[test]
fn reset_after_sampling_error_drops_blender_and_preserves_uncached_mode() {
    let blender = Arc::new(EmptyBlender);
    let lifetime = Arc::downgrade(&blender);
    let mut context =
        SamplerContext::default().with_world_fields(WorldFields::default().with_blender(blender));
    let result: Result<(), SampleError> = context.with_buffer(64, |_, buffer| {
        buffer.fill(42.0);
        Err(SampleError::RecursiveCache)
    });
    assert_eq!(result, Err(SampleError::RecursiveCache));
    let allocation = context.scratch[0].as_ptr();
    context.reset();
    assert!(lifetime.upgrade().is_none());
    assert!(context.caches.is_none());
    context
        .with_buffer(32, |_, buffer| {
            assert_eq!(buffer.as_ptr(), allocation);
            Ok(())
        })
        .unwrap();
}

#[test]
fn unary_bulk_keeps_child_failure_writes_and_full_buffer_tail() {
    #[derive(Debug)]
    struct PartialInput;
    impl DensitySampler for PartialInput {
        fn sample_value(&self, _: &mut SamplerContext, _: [i32; 3]) -> Result<f32, SampleError> {
            Err(SampleError::ZeroGradientPeriod)
        }
        fn sample_volume(
            &self,
            _: &mut SamplerContext,
            buffer: &mut [f32],
            _: DensityVolume,
        ) -> Result<(), SampleError> {
            buffer[0] = -3.0;
            Err(SampleError::ZeroGradientPeriod)
        }
    }
    let volume = DensityVolume::new([1; 3], [0; 3], [1; 3]).unwrap();
    let mut context = SamplerContext::default();
    let mut buffer = [17.0; 3];
    let sampler = UnarySampler {
        input: Arc::new(PartialInput),
        operation: UnaryOp::Square,
    };
    assert_eq!(
        sampler.sample_volume(&mut context, &mut buffer, volume),
        Err(SampleError::ZeroGradientPeriod)
    );
    assert_eq!(buffer, [-3.0, 17.0, 17.0]);
    let sampler = UnarySampler {
        input: Arc::new(ConstantSampler(-3.0)),
        operation: UnaryOp::Square,
    };
    sampler
        .sample_volume(&mut context, &mut buffer, volume)
        .unwrap();
    assert_eq!(buffer, [9.0; 3]);
}

#[test]
fn binary_bulk_preserves_child_failure_order_and_output() {
    #[derive(Debug)]
    struct Input {
        name: &'static str,
        value: f32,
        fail: bool,
        calls: Arc<std::sync::Mutex<Vec<&'static str>>>,
    }
    impl DensitySampler for Input {
        fn sample_value(&self, _: &mut SamplerContext, _: [i32; 3]) -> Result<f32, SampleError> {
            unreachable!("bulk-only fixture")
        }
        fn sample_volume(
            &self,
            _: &mut SamplerContext,
            buffer: &mut [f32],
            _: DensityVolume,
        ) -> Result<(), SampleError> {
            self.calls.lock().unwrap().push(self.name);
            buffer.fill(self.value);
            if self.fail {
                Err(SampleError::ZeroGradientPeriod)
            } else {
                Ok(())
            }
        }
    }
    let volume = DensityVolume::new([1; 3], [0; 3], [1; 3]).unwrap();
    for left_fails in [true, false] {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sampler = BinarySampler {
            left: Arc::new(Input {
                name: "left",
                value: 3.0,
                fail: left_fails,
                calls: calls.clone(),
            }),
            right: Arc::new(Input {
                name: "right",
                value: 7.0,
                fail: true,
                calls: calls.clone(),
            }),
            operation: BinaryOp::Multiply,
        };
        let mut context = SamplerContext::default();
        let mut wrong_size = [17.0; 2];
        assert!(
            sampler
                .sample_volume(&mut context, &mut wrong_size, volume)
                .is_err()
        );
        assert_eq!(wrong_size, [17.0; 2]);
        assert!(calls.lock().unwrap().is_empty());
        let mut output = [17.0];
        assert_eq!(
            sampler.sample_volume(&mut context, &mut output, volume),
            Err(SampleError::ZeroGradientPeriod)
        );
        assert_eq!(output, [3.0]);
        assert_eq!(
            *calls.lock().unwrap(),
            if left_fails {
                vec!["left"]
            } else {
                vec!["left", "right"]
            }
        );
    }
}
/// A y-fixed slice's plane, kept by `SamplerContext::with_planes`, gives the
/// values fresh sampling gives at other heights and vertical steps, and is
/// sampled once for one x/z lattice.
#[test]
fn kept_planes_match_fresh_slices_across_vertical_lattices() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Debug)]
    struct Counted(NoiseSampler, AtomicUsize);
    impl DensitySampler for Counted {
        fn sample_value(&self, c: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            self.0.sample_value(c, p)
        }
        fn sample_volume(
            &self,
            c: &mut SamplerContext,
            out: &mut [f32],
            v: DensityVolume,
        ) -> Result<(), SampleError> {
            self.1.fetch_add(1, Ordering::Relaxed);
            self.0.sample_volume(c, out, v)
        }
    }
    let input = Arc::new(Counted(
        NoiseSampler {
            noise: Arc::new(PerlinNoise::new(&mut LegacyRandom::new(5))),
            xz_scale: 0.3,
            y_scale: 0.7,
        },
        AtomicUsize::new(0),
    ));
    let slice = slice::SliceSampler {
        input: input.clone(),
        axes: slice::SliceAxes::Y(0),
    };
    let lattices = [
        DensityVolume::new([5, 9, 4], [-8, -64, 12], [4, 64, 4]).unwrap(),
        DensityVolume::new([5, 17, 4], [-8, 0, 12], [4, 8, 4]).unwrap(),
    ];
    let mut kept = SamplerContext::sparse().with_planes();
    for (i, volume) in lattices.into_iter().enumerate() {
        let mut fresh = vec![0.0; volume.size()];
        slice
            .sample_volume(&mut SamplerContext::sparse(), &mut fresh, volume)
            .unwrap();
        let mut reused = vec![1.0; volume.size()];
        slice.sample_volume(&mut kept, &mut reused, volume).unwrap();
        assert_eq!(fresh, reused, "lattice {i}");
    }
    // Two fresh evaluations and one kept plane.
    assert_eq!(input.1.load(Ordering::Relaxed), 3);
}

#[test]
fn lerp_samples_its_branches_only_where_alpha_reads_them() {
    // Hides `sample_needed`, so the branch is sampled everywhere.
    #[derive(Debug)]
    struct Everywhere(Arc<dyn DensitySampler>);
    impl DensitySampler for Everywhere {
        fn sample_value(&self, c: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            self.0.sample_value(c, p)
        }
        fn sample_volume(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.0.sample_volume(context, buffer, volume)
        }
    }
    // The overworld's terrain noise: its alpha is often exactly 0 or 1.
    let blended = BlendedNoise {
        xz_scale: 0.25,
        y_scale: 0.125,
        xz_factor: 80.0,
        y_factor: 160.0,
        smear_scale_multiplier: 8.0,
    };
    let lerp = blended.compile(&mut LegacyRandom::new(12345)).unwrap();
    let everywhere = |value: &DensityValue| match value {
        DensityValue::Sampler(sampler) => {
            DensityValue::Sampler(Arc::new(Everywhere(Arc::clone(sampler))))
        }
        DensityValue::Constant(value) => DensityValue::Constant(*value),
    };
    let reference = LerpSampler {
        alpha: Arc::clone(&lerp.alpha),
        first: everywhere(&lerp.first),
        second: everywhere(&lerp.second),
    };
    let mut context = SamplerContext::default();
    let (mut clamped, mut mixed) = (0, 0);
    for (sizes, minimum, steps) in [
        ([5, 49, 5], [0, -64, 0], [4, 8, 4]),
        ([5, 49, 5], [-2000, -64, 3000], [4, 8, 4]),
        ([3, 64, 2], [512, -64, -512], [4, 6, 4]),
        ([2, 65, 2], [96, -64, 96], [4, 6, 4]),
    ] {
        let volume = DensityVolume::new(sizes, minimum, steps).unwrap();
        let (mut actual, mut expected) = (vec![0.0; volume.size()], vec![0.0; volume.size()]);
        lerp.sample_volume(&mut context, &mut actual, volume)
            .unwrap();
        reference
            .sample_volume(&mut context, &mut expected, volume)
            .unwrap();
        assert_eq!(
            actual.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            expected.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            "{sizes:?} {minimum:?}"
        );
        lerp.alpha
            .sample_volume(&mut context, &mut actual, volume)
            .unwrap();
        clamped += actual.iter().filter(|&&a| a == 0.0 || a == 1.0).count();
        mixed += actual.iter().filter(|&&a| a != 0.0 && a != 1.0).count();
    }
    // Both kinds of alpha occur, so both branches are skipped somewhere and read somewhere.
    assert!(clamped > 0 && mixed > 0, "{clamped} {mixed}");
}

#[test]
fn choices_read_their_branches_only_where_they_ask_for_them() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    /// A noise that spoils every value `sample_needed` was not asked for, and counts them.
    #[derive(Debug)]
    struct Spoiled(NoiseSampler, AtomicUsize);
    impl DensitySampler for Spoiled {
        fn sample_value(&self, c: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            self.0.sample_value(c, p)
        }
        fn sample_volume(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.0.sample_volume(context, buffer, volume)
        }
        fn sample_needed(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
            needed: &[u64],
        ) -> Result<(), SampleError> {
            self.0.sample_volume(context, buffer, volume)?;
            let size_y = volume.sizes()[1];
            let words = mask_words(size_y);
            for (index, value) in buffer.iter_mut().enumerate() {
                let col = index / size_y;
                let y = index % size_y;
                if (needed[col * words + y / 64] >> (y % 64)) & 1 == 0 {
                    *value = f32::NAN;
                    self.1.fetch_add(1, Ordering::Relaxed);
                }
            }
            Ok(())
        }
    }
    let leaves: [Arc<Spoiled>; 9] = std::array::from_fn(|seed| {
        let noise = NoiseSampler {
            noise: Arc::new(PerlinNoise::new(&mut LegacyRandom::new(seed as i64))),
            xz_scale: 0.07,
            y_scale: 0.11,
        };
        Arc::new(Spoiled(noise, AtomicUsize::new(0)))
    });
    let leaf = |index: usize| -> Arc<dyn DensitySampler> { leaves[index].clone() };
    let unary = |input, operation| -> Arc<dyn DensitySampler> {
        Arc::new(UnarySampler { input, operation })
    };
    // range_choice(0, in: 1 * 2, out: interval_select(2, [3, min(4, 5), lerp(clamp(6 * 4), 7, 8)]))
    let (range, thresholds) = ([-0.2, 0.3], [-0.15, 0.15]);
    let clamp = UnaryOp::Clamp { min: 0.0, max: 1.0 };
    let lerp = LerpSampler {
        alpha: unary(unary(leaf(6), UnaryOp::Multiply(4.0)), clamp),
        first: DensityValue::Sampler(leaf(7)),
        second: DensityValue::Sampler(leaf(8)),
    };
    let minimum = BinarySampler {
        left: leaf(4),
        right: leaf(5),
        operation: BinaryOp::Minimum {
            right_min: f32::NEG_INFINITY,
        },
    };
    let select = IntervalSelectSampler::new(
        leaf(2),
        thresholds.to_vec(),
        vec![leaf(3), Arc::new(minimum), Arc::new(lerp)],
    )
    .unwrap();
    let choice = RangeChoiceSampler {
        input: leaf(0),
        min_inclusive: range[0],
        max_exclusive: range[1],
        when_in_range: unary(leaf(1), UnaryOp::Multiply(2.0)),
        when_out_of_range: Arc::new(select),
    };
    let mut context = SamplerContext::default();
    for (sizes, minimum, steps, masks) in [
        ([5, 49, 5], [0, -64, 0], [4, 8, 4], true),
        ([3, 64, 2], [512, -64, -512], [4, 6, 4], true),
        ([2, 65, 2], [96, -64, 96], [4, 6, 4], true),
        // Too tall for multi-word demand masks: everything is sampled.
        (
            [2, MAX_MASK_Y as i32 + 1, 2],
            [96, -64, 96],
            [4, 6, 4],
            false,
        ),
    ] {
        let volume = DensityVolume::new(sizes, minimum, steps).unwrap();
        // Every noise over the whole volume, then the choices spelled out value by value.
        let all: Vec<Vec<f32>> = (leaves.iter())
            .map(|leaf| {
                let mut values = vec![0.0; volume.size()];
                leaf.0
                    .sample_volume(&mut context, &mut values, volume)
                    .unwrap();
                values
            })
            .collect();
        let expected: Vec<f32> = (0..volume.size())
            .map(|i| {
                let value = |leaf: usize| all[leaf][i];
                if value(0) >= range[0] && value(0) < range[1] {
                    value(1) * 2.0
                } else if value(2) < thresholds[0] {
                    value(3)
                } else if value(2) < thresholds[1] {
                    value(4).min(value(5))
                } else {
                    let alpha = (value(6) * 4.0).clamp(0.0, 1.0);
                    if alpha == 0.0 {
                        value(7)
                    } else if alpha == 1.0 {
                        value(8)
                    } else {
                        value(7) + alpha * (value(8) - value(7))
                    }
                }
            })
            .collect();
        leaves
            .iter()
            .for_each(|leaf| leaf.1.store(0, Ordering::Relaxed));
        let mut actual = vec![19.0; volume.size()];
        choice
            .sample_volume(&mut context, &mut actual, volume)
            .unwrap();
        assert_eq!(
            actual.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            expected.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            "{sizes:?} {minimum:?}"
        );
        // The selector and the in-range branch are read everywhere; every other noise was
        // spared part of the volume, without changing a value above.
        let spoiled = leaves.each_ref().map(|leaf| leaf.1.load(Ordering::Relaxed));
        assert_eq!(spoiled[..2], [0, 0], "{sizes:?}");
        for (leaf, &count) in spoiled.iter().enumerate().skip(2) {
            assert_eq!(count > 0, masks, "noise {leaf} of {sizes:?}: {count}");
        }
    }
}

#[test]
fn interpolation_reuses_captured_lattice_samples_bit_for_bit() {
    let noise: Arc<dyn DensitySampler> = Arc::new(NoiseSampler {
        noise: Arc::new(PerlinNoise::new(&mut LegacyRandom::new(7))),
        xz_scale: 0.37,
        y_scale: 0.21,
    });
    let gradient: Arc<dyn DensitySampler> = Arc::new(GradientSampler::new(
        Axis::Y,
        TilingMode::ClampToEdge,
        -64,
        64,
        1.0,
        -1.0,
    ));
    let input: Arc<dyn DensitySampler> = Arc::new(BinarySampler {
        left: noise,
        right: gradient,
        operation: BinaryOp::Add,
    });
    assert!(is_pointwise(&input));
    let sampler = InterpolatedSampler::new(input, 4, 4)
        .unwrap()
        .with_identity(9, 1);
    let blocks = DensityVolume::new([16, 40, 16], [32, -20, -16], [1; 3]).unwrap();
    let mut expected = vec![0.0; blocks.size()];
    sampler
        .sample_volume(&mut SamplerContext::cached(), &mut expected, blocks)
        .unwrap();
    // Captures from aligned lattice volumes. Partial: the chunk, its +X
    // neighbour and a short +Z piece leave gaps per column. Complete but the
    // top layer: every column misses the same run.
    let partial: &[([i32; 3], [i32; 3])] = &[
        ([4, 10, 4], [32, -20, -16]),
        ([4, 10, 4], [48, -20, -16]),
        ([4, 3, 4], [32, -12, 0]),
    ];
    let top_missing: &[([i32; 3], [i32; 3])] = &[
        ([4, 10, 4], [32, -20, -16]),
        ([1, 10, 4], [48, -20, -16]),
        ([4, 10, 1], [32, -20, 0]),
        ([1, 10, 1], [48, -20, 0]),
    ];
    for pieces in [&partial[..0], &partial[..1], partial, top_missing] {
        let mut capture = SamplerContext::cached();
        capture.capture_lattice();
        for (sizes, minimum) in pieces {
            let volume = DensityVolume::new(*sizes, *minimum, [4; 3]).unwrap();
            let mut buffer = vec![0.0; volume.size()];
            sampler
                .sample_volume(&mut capture, &mut buffer, volume)
                .unwrap();
        }
        let lattice = capture.take_lattice_capture();
        assert_eq!(lattice.len(), pieces.len());
        let mut context = SamplerContext::cached();
        context.set_lattice(lattice);
        let mut output = vec![0.0; blocks.size()];
        sampler
            .sample_volume(&mut context, &mut output, blocks)
            .unwrap();
        assert_eq!(
            output.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            expected.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            "{pieces:?}"
        );
    }
    // Another function's samples are never used.
    let mut capture = SamplerContext::cached();
    capture.capture_lattice();
    let volume = DensityVolume::new([4, 10, 4], [32, -20, -16], [4; 3]).unwrap();
    let mut buffer = vec![0.0; volume.size()];
    sampler
        .sample_volume(&mut capture, &mut buffer, volume)
        .unwrap();
    let lattice = capture.take_lattice_capture();
    let mut context = SamplerContext::cached();
    context.set_lattice(lattice);
    let mut output = vec![0.0; blocks.size()];
    InterpolatedSampler::new(Arc::new(ConstantSampler(5.0)), 4, 4)
        .unwrap()
        .with_identity(9, 2)
        .sample_volume(&mut context, &mut output, blocks)
        .unwrap();
    assert!(output.iter().all(|v| *v == 5.0));
}

#[test]
fn interpolated_binary_bounds_and_cache_sample_needed_match_unmasked_bit_for_bit() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct CountingSpoiled {
        inner: Arc<dyn DensitySampler>,
        calls: AtomicUsize,
        spoiled: AtomicUsize,
    }
    impl DensitySampler for CountingSpoiled {
        fn sample_value(&self, c: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.inner.sample_value(c, p)
        }
        fn sample_volume(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.inner.sample_volume(context, buffer, volume)
        }
        fn sample_needed(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
            needed: &[u64],
        ) -> Result<(), SampleError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.inner.sample_volume(context, buffer, volume)?;
            let size_y = volume.sizes()[1];
            for (index, value) in buffer[..volume.size()].iter_mut().enumerate() {
                if (needed[index / size_y] >> (index % size_y)) & 1 == 0 {
                    *value = f32::NAN;
                    self.spoiled.fetch_add(1, Ordering::Relaxed);
                }
            }
            Ok(())
        }
    }

    let noise = |seed: i64| -> Arc<dyn DensitySampler> {
        Arc::new(NoiseSampler {
            noise: Arc::new(PerlinNoise::new(&mut LegacyRandom::new(seed))),
            xz_scale: 0.09,
            y_scale: 0.13,
        })
    };

    // 1. InterpolatedSampler::sample_needed skips unmasked coarse cells and short-circuits all-zero masks.
    let child = Arc::new(CountingSpoiled {
        inner: noise(11),
        calls: AtomicUsize::new(0),
        spoiled: AtomicUsize::new(0),
    });
    let interp = InterpolatedSampler::new(child.clone(), 4, 8).unwrap();
    let volume = DensityVolume::new([12, 32, 8], [-5, -16, 3], [1; 3]).unwrap();
    let mut full = vec![0.0; volume.size()];
    interp
        .sample_volume(&mut SamplerContext::default(), &mut full, volume)
        .unwrap();
    child.calls.store(0, Ordering::Relaxed);
    child.spoiled.store(0, Ordering::Relaxed);
    let cols = volume.sizes()[0] * volume.sizes()[2];
    let zero_mask = vec![0u64; cols];
    let mut untouched = vec![42.0; volume.size()];
    interp
        .sample_needed(
            &mut SamplerContext::default(),
            &mut untouched,
            volume,
            &zero_mask,
        )
        .unwrap();
    // All-zero mask propagates an all-zero coarse mask to the child while skipping writes.
    assert_eq!(child.calls.load(Ordering::Relaxed), 1);
    assert!(child.spoiled.load(Ordering::Relaxed) > 0);
    assert!(untouched.iter().all(|&v| v == 42.0));
    child.spoiled.store(0, Ordering::Relaxed);

    // Only request top 8 blocks of a few columns; coarse lower cells must be skipped while every needed block is bit-exact.
    let mut partial_mask = vec![0u64; cols];
    for c in [0, 7, cols / 2, cols - 1] {
        partial_mask[c] = 0xFFu64 << 24;
    }
    let mut actual = vec![-99.0; volume.size()];
    interp
        .sample_needed(
            &mut SamplerContext::default(),
            &mut actual,
            volume,
            &partial_mask,
        )
        .unwrap();
    assert!(child.spoiled.load(Ordering::Relaxed) > 0);
    let sy = volume.sizes()[1];
    for (col, &mask) in partial_mask.iter().enumerate() {
        for y in 0..sy {
            if (mask >> y) & 1 != 0 {
                let idx = col * sy + y;
                assert_eq!(
                    actual[idx].to_bits(),
                    full[idx].to_bits(),
                    "col={col} y={y}"
                );
            }
        }
    }

    // 2. BinarySampler Minimum/Maximum bulk paths match unshortcircuited vanilla semantics, including special floats.
    let right_min_child = Arc::new(CountingSpoiled {
        inner: Arc::new(UnarySampler {
            input: noise(23),
            operation: UnaryOp::Clamp {
                min: 0.25,
                max: 1.5,
            },
        }),
        calls: AtomicUsize::new(0),
        spoiled: AtomicUsize::new(0),
    });
    let min_sampler = BinarySampler {
        left: noise(19),
        right: right_min_child.clone(),
        operation: BinaryOp::Minimum { right_min: 0.25 },
    };
    let max_right_child = Arc::new(CountingSpoiled {
        inner: Arc::new(UnarySampler {
            input: noise(31),
            operation: UnaryOp::Clamp {
                min: -1.5,
                max: -0.25,
            },
        }),
        calls: AtomicUsize::new(0),
        spoiled: AtomicUsize::new(0),
    });
    let max_sampler = BinarySampler {
        left: noise(29),
        right: max_right_child.clone(),
        operation: BinaryOp::Maximum { right_max: -0.25 },
    };
    let vol = DensityVolume::new([4, 32, 4], [0, -64, 0], [1; 3]).unwrap();
    let full_vol_mask = vec![(1u64 << 32) - 1; 4 * 4];
    let mut ctx = SamplerContext::default();
    for (sampler, child) in [
        (&min_sampler, &right_min_child),
        (&max_sampler, &max_right_child),
    ] {
        let mut got = vec![0.0; vol.size()];
        sampler
            .sample_needed(&mut ctx, &mut got, vol, &full_vol_mask)
            .unwrap();
        let mut lhs = vec![0.0; vol.size()];
        let mut rhs = vec![0.0; vol.size()];
        sampler.left.sample_volume(&mut ctx, &mut lhs, vol).unwrap();
        child.inner.sample_volume(&mut ctx, &mut rhs, vol).unwrap();
        for i in 0..vol.size() {
            let expected = match sampler.operation {
                BinaryOp::Minimum { .. } => lhs[i].min(rhs[i]),
                BinaryOp::Maximum { .. } => lhs[i].max(rhs[i]),
                _ => unreachable!(),
            };
            assert_eq!(got[i].to_bits(), expected.to_bits(), "index {i}");
        }
    }

    // Vanilla `BinaryFunction.sampleVolume` never short-circuits on `right_max`/`right_min`, even with out-of-range bounds.
    let untrusted_max = BinarySampler {
        left: Arc::new(ConstantSampler(0.0)),
        right: Arc::new(ConstantSampler(f32::from_bits(962_090_128))),
        operation: BinaryOp::Maximum {
            right_max: f32::from_bits(0xdbf6_7bbe),
        },
    };
    let single = DensityVolume::new([1, 2, 1], [0; 3], [1; 3]).unwrap();
    let mut untrusted_out = vec![0.0; single.size()];
    untrusted_max
        .sample_volume(&mut ctx, &mut untrusted_out, single)
        .unwrap();
    assert_eq!(
        untrusted_out
            .iter()
            .map(|v| v.to_bits())
            .collect::<Vec<_>>(),
        vec![962_090_128, 962_090_128],
        "sample_volume must match vanilla unshortcircuited bulk max"
    );
    let mut untrusted_needed = vec![0.0; single.size()];
    untrusted_max
        .sample_needed(&mut ctx, &mut untrusted_needed, single, &[0b11])
        .unwrap();
    assert_eq!(
        untrusted_needed
            .iter()
            .map(|v| v.to_bits())
            .collect::<Vec<_>>(),
        vec![962_090_128, 962_090_128],
        "sample_needed must match vanilla unshortcircuited bulk max"
    );

    // Also verify special float values (-0.0, +0.0, +/-Inf, NaN) on Minimum/Maximum bulk paths.
    #[derive(Debug)]
    struct TableSampler(Vec<f32>);
    impl DensitySampler for TableSampler {
        fn sample_value(&self, _: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            Ok(self.0[p[1] as usize])
        }
        fn sample_volume(
            &self,
            _: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            buffer[..volume.size()].copy_from_slice(&self.0[..volume.size()]);
            Ok(())
        }
    }
    let specials = vec![
        -0.0_f32,
        0.0,
        f32::NEG_INFINITY,
        f32::INFINITY,
        f32::NAN,
        -1.0,
        1.0,
        0.25,
    ];
    let special_vol = DensityVolume::new([1, specials.len() as i32, 1], [0; 3], [1; 3]).unwrap();
    let special_mask = [(1u64 << specials.len()) - 1];
    let special_right = Arc::new(CountingSpoiled {
        inner: Arc::new(ConstantSampler(0.25)),
        calls: AtomicUsize::new(0),
        spoiled: AtomicUsize::new(0),
    });
    let special_min = BinarySampler {
        left: Arc::new(TableSampler(specials.clone())),
        right: special_right,
        operation: BinaryOp::Minimum { right_min: 0.25 },
    };
    let mut got_special = vec![99.0; specials.len()];
    special_min
        .sample_needed(&mut ctx, &mut got_special, special_vol, &special_mask)
        .unwrap();
    for (i, &lhs) in specials.iter().enumerate() {
        let want = if 0.25 < lhs { 0.25 } else { lhs };
        assert_eq!(
            got_special[i].to_bits(),
            want.to_bits(),
            "special min[{i}] lhs={lhs}"
        );
    }
    let special_max_right = Arc::new(CountingSpoiled {
        inner: Arc::new(ConstantSampler(-0.25)),
        calls: AtomicUsize::new(0),
        spoiled: AtomicUsize::new(0),
    });
    let special_max = BinarySampler {
        left: Arc::new(TableSampler(specials.clone())),
        right: special_max_right,
        operation: BinaryOp::Maximum { right_max: -0.25 },
    };
    let mut got_special_max = vec![99.0; specials.len()];
    special_max
        .sample_needed(&mut ctx, &mut got_special_max, special_vol, &special_mask)
        .unwrap();
    for (i, &lhs) in specials.iter().enumerate() {
        let want = if -0.25 > lhs { -0.25 } else { lhs };
        assert_eq!(
            got_special_max[i].to_bits(),
            want.to_bits(),
            "special max[{i}] lhs={lhs}"
        );
    }

    // 3. CachingDensitySampler::sample_needed populates the cache on empty masks, skips the copy, and delegates when uncached.
    let cached_child = Arc::new(CountingSpoiled {
        inner: Arc::new(ConstantSampler(7.5)),
        calls: AtomicUsize::new(0),
        spoiled: AtomicUsize::new(0),
    });
    let cached = CachingDensitySampler::new(0, cached_child.clone()).unwrap();
    let mut cached_ctx = SamplerContext::cached();
    let small_vol = DensityVolume::new([2, 8, 2], [0, 0, 0], [1; 3]).unwrap();
    let mut buf = vec![1.0; small_vol.size()];
    cached
        .sample_needed(&mut cached_ctx, &mut buf, small_vol, &[0; 4])
        .unwrap();
    assert_eq!(cached_child.calls.load(Ordering::Relaxed), 1);
    assert!(buf.iter().all(|&v| v == 1.0));
    assert_eq!(cached.sample_value(&mut cached_ctx, [0, 0, 0]), Ok(7.5));
    assert_eq!(cached_child.calls.load(Ordering::Relaxed), 1);
    cached
        .sample_volume(&mut cached_ctx, &mut buf, small_vol)
        .unwrap();
    assert_eq!(cached_child.calls.load(Ordering::Relaxed), 1);
    assert!(buf.iter().all(|&v| v == 7.5));
    let mut uncached_ctx = SamplerContext::default();
    let mut oversized = vec![0.0; small_vol.size() + 3];
    cached
        .sample_needed(&mut uncached_ctx, &mut oversized, small_vol, &[0b1; 4])
        .unwrap();
    assert_eq!(cached_child.calls.load(Ordering::Relaxed), 2);
    assert_eq!(oversized[0], 7.5);

    // Wrapping volumes across i32::MAX fall back cleanly in InterpolatedSampler::sample_needed.
    let wrap_vol = DensityVolume::new([2, 4, 2], [i32::MAX - 1, 0, 0], [1; 3]).unwrap();
    let mut wrap_full = vec![0.0; wrap_vol.size()];
    let mut wrap_masked = vec![0.0; wrap_vol.size()];
    let mut wrap_ctx = SamplerContext::default();
    interp
        .sample_volume(&mut wrap_ctx, &mut wrap_full, wrap_vol)
        .unwrap();
    interp
        .sample_needed(&mut wrap_ctx, &mut wrap_masked, wrap_vol, &[0b1111; 4])
        .unwrap();
    assert_eq!(
        wrap_masked.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        wrap_full.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
    );

    // 4. vertical_cell_alignment computes exact LCM across DAGs and returns None for unknown samplers.
    let interp8: Arc<dyn DensitySampler> =
        Arc::new(InterpolatedSampler::new(noise(1), 4, 8).unwrap());
    let interp6: Arc<dyn DensitySampler> =
        Arc::new(InterpolatedSampler::new(noise(2), 4, 6).unwrap());
    let combined: Arc<dyn DensitySampler> = Arc::new(BinarySampler {
        left: interp8.clone(),
        right: interp6,
        operation: BinaryOp::Add,
    });
    assert_eq!(vertical_cell_alignment(&noise(1)), Some(1));
    assert_eq!(vertical_cell_alignment(&interp8), Some(8));
    assert_eq!(vertical_cell_alignment(&combined), Some(24));
    let unknown: Arc<dyn DensitySampler> = cached_child;
    assert_eq!(vertical_cell_alignment(&unknown), None);
}

#[test]
fn binary_min_max_bulk_respects_active_blender_outside_compiled_range() {
    use crate::density::graph::{DensityCompiler, DensityGraph, GraphBinary, GraphNode};

    #[derive(Debug)]
    struct OverrideBlender {
        value: f32,
    }
    impl DensityBlender for OverrideBlender {
        fn is_empty(&self) -> bool {
            false
        }
        fn blend_density(&self, _position: [i32; 3], _input: f32) -> f32 {
            self.value
        }
    }

    // Compiled Minimum/Maximum graphs with overlapping ranges whose right branch wraps BlendDensity.
    let mut graph = DensityGraph::new();
    let left_grad = graph
        .insert(GraphNode::Gradient {
            axis: Axis::Y,
            tiling: TilingMode::ClampToEdge,
            from: 0,
            to: 4,
            low: 0.0,
            high: 1.0,
        })
        .unwrap();
    let right_hi_input = graph
        .insert(GraphNode::Gradient {
            axis: Axis::Y,
            tiling: TilingMode::ClampToEdge,
            from: 0,
            to: 4,
            low: 0.5,
            high: 2.0,
        })
        .unwrap();
    let right_hi_blended = graph
        .insert(GraphNode::BlendDensity(right_hi_input))
        .unwrap();
    let min_node = graph
        .insert(GraphNode::Binary {
            kind: GraphBinary::Minimum,
            left: left_grad,
            right: right_hi_blended,
        })
        .unwrap();

    let right_lo_input = graph
        .insert(GraphNode::Gradient {
            axis: Axis::Y,
            tiling: TilingMode::ClampToEdge,
            from: 0,
            to: 4,
            low: -1.0,
            high: 0.5,
        })
        .unwrap();
    let right_lo_blended = graph
        .insert(GraphNode::BlendDensity(right_lo_input))
        .unwrap();
    let max_node = graph
        .insert(GraphNode::Binary {
            kind: GraphBinary::Maximum,
            left: left_grad,
            right: right_lo_blended,
        })
        .unwrap();

    let mut compiler = DensityCompiler::new(graph);
    let min_sampler = compiler.get_sampler(min_node).unwrap();
    let max_sampler = compiler.get_sampler(max_node).unwrap();

    // Volume covers y = 0..5 where left = [0.0, 0.25, 0.5, 0.75, 1.0].
    let volume = DensityVolume::new([1, 5, 1], [0, 0, 0], [1; 3]).unwrap();

    // Minimum: right_min = 0.5, left[1] = 0.25 <= 0.5, active blender returns -0.5 for every y.
    let mut min_ctx = SamplerContext::default().with_world_fields(
        WorldFields::default().with_blender(Arc::new(OverrideBlender { value: -0.5 })),
    );
    let mut min_vol = vec![0.0; volume.size()];
    min_sampler
        .sample_volume(&mut min_ctx, &mut min_vol, volume)
        .unwrap();
    assert_eq!(min_vol, vec![-0.5; 5]);

    let mask = [0b10110u64]; // y = 1 (0.25), y = 2 (0.5), y = 4 (1.0)
    let mut min_needed = vec![99.0; volume.size()];
    min_sampler
        .sample_needed(&mut min_ctx, &mut min_needed, volume, &mask)
        .unwrap();
    for y in [1usize, 2, 4] {
        assert_eq!(min_needed[y], -0.5, "min sample_needed at y={y}");
    }

    // Maximum: right_max = 0.5, left[3] = 0.75 >= 0.5, active blender returns 1.5 for every y.
    let mut max_ctx = SamplerContext::default().with_world_fields(
        WorldFields::default().with_blender(Arc::new(OverrideBlender { value: 1.5 })),
    );
    let mut max_vol = vec![0.0; volume.size()];
    max_sampler
        .sample_volume(&mut max_ctx, &mut max_vol, volume)
        .unwrap();
    assert_eq!(max_vol, vec![1.5; 5]);

    let mut max_needed = vec![-99.0; volume.size()];
    max_sampler
        .sample_needed(&mut max_ctx, &mut max_needed, volume, &mask)
        .unwrap();
    for y in [1usize, 2, 4] {
        assert_eq!(max_needed[y], 1.5, "max sample_needed at y={y}");
    }

    // With EmptyBlender, BlendDensity is identity so min(left, right_hi) and max(left, right_lo) equal left.
    let mut empty_ctx = SamplerContext::default()
        .with_world_fields(WorldFields::default().with_blender(Arc::new(EmptyBlender)));
    let mut unblended_min = vec![0.0; volume.size()];
    min_sampler
        .sample_volume(&mut empty_ctx, &mut unblended_min, volume)
        .unwrap();
    assert_eq!(unblended_min, vec![0.0, 0.25, 0.5, 0.75, 1.0]);
    let mut unblended_max = vec![0.0; volume.size()];
    max_sampler
        .sample_volume(&mut empty_ctx, &mut unblended_max, volume)
        .unwrap();
    assert_eq!(unblended_max, vec![0.0, 0.25, 0.5, 0.75, 1.0]);
}

#[test]
fn multi_word_demand_masks_cover_384_y_and_skip_unmasked_branches() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct CountingMultiWord {
        inner: Arc<dyn DensitySampler>,
        skipped: AtomicUsize,
    }
    impl DensitySampler for CountingMultiWord {
        fn sample_value(&self, c: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            self.inner.sample_value(c, p)
        }
        fn sample_volume(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.inner.sample_volume(context, buffer, volume)
        }
        fn sample_needed(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
            needed: &[u64],
        ) -> Result<(), SampleError> {
            self.inner.sample_volume(context, buffer, volume)?;
            let size_y = volume.sizes()[1];
            let words = mask_words(size_y);
            for (index, value) in buffer[..volume.size()].iter_mut().enumerate() {
                let col = index / size_y;
                let y = index % size_y;
                if (needed[col * words + y / 64] >> (y % 64)) & 1 == 0 {
                    *value = f32::NAN;
                    self.skipped.fetch_add(1, Ordering::Relaxed);
                }
            }
            Ok(())
        }
    }

    #[derive(Debug)]
    struct Unmasked(Arc<dyn DensitySampler>);
    impl DensitySampler for Unmasked {
        fn sample_value(&self, c: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            self.0.sample_value(c, p)
        }
        fn sample_volume(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.0.sample_volume(context, buffer, volume)
        }
    }

    let noise = |seed: i64| -> Arc<dyn DensitySampler> {
        Arc::new(NoiseSampler {
            noise: Arc::new(PerlinNoise::new(&mut LegacyRandom::new(seed))),
            xz_scale: 0.08,
            y_scale: 0.11,
        })
    };
    let interp = |input: Arc<dyn DensitySampler>| -> Arc<dyn DensitySampler> {
        Arc::new(InterpolatedSampler::new(input, 4, 8).unwrap())
    };

    let outside_leaf = Arc::new(CountingMultiWord {
        inner: noise(41),
        skipped: AtomicUsize::new(0),
    });
    let choice_input: Arc<dyn DensitySampler> = Arc::new(GradientSampler::new(
        Axis::Y,
        TilingMode::MirroredRepeat,
        -64,
        64,
        -1.0,
        1.0,
    ));
    let choice_in = interp(noise(42));
    let choice = RangeChoiceSampler {
        input: choice_input.clone(),
        min_inclusive: -0.2,
        max_exclusive: 0.6,
        when_in_range: choice_in.clone(),
        when_out_of_range: interp(outside_leaf.clone()),
    };
    let choice_ref = RangeChoiceSampler {
        input: choice_input,
        min_inclusive: -0.2,
        max_exclusive: 0.6,
        when_in_range: choice_in,
        when_out_of_range: Arc::new(Unmasked(interp(noise(41)))),
    };

    let first_leaf = Arc::new(CountingMultiWord {
        inner: noise(43),
        skipped: AtomicUsize::new(0),
    });
    let second_leaf = Arc::new(CountingMultiWord {
        inner: noise(44),
        skipped: AtomicUsize::new(0),
    });
    let alpha: Arc<dyn DensitySampler> = Arc::new(UnarySampler {
        input: Arc::new(GradientSampler::new(
            Axis::Y,
            TilingMode::MirroredRepeat,
            -64,
            64,
            -0.5,
            1.5,
        )),
        operation: UnaryOp::Clamp { min: 0.0, max: 1.0 },
    });
    let lerp = LerpSampler {
        alpha: alpha.clone(),
        first: DensityValue::Sampler(interp(first_leaf.clone())),
        second: DensityValue::Sampler(interp(second_leaf.clone())),
    };
    let lerp_ref = LerpSampler {
        alpha,
        first: DensityValue::Sampler(Arc::new(Unmasked(interp(noise(43))))),
        second: DensityValue::Sampler(Arc::new(Unmasked(interp(noise(44))))),
    };

    let mut ctx = SamplerContext::default();
    for size_y in [130, 384] {
        let volume = DensityVolume::new([4, size_y, 4], [0, -64, 0], [1; 3]).unwrap();
        let (mut got, mut expected) = (vec![0.0; volume.size()], vec![0.0; volume.size()]);

        outside_leaf.skipped.store(0, Ordering::Relaxed);
        choice.sample_volume(&mut ctx, &mut got, volume).unwrap();
        choice_ref
            .sample_volume(&mut ctx, &mut expected, volume)
            .unwrap();
        assert!(
            outside_leaf.skipped.load(Ordering::Relaxed) > 0,
            "choice did not skip coarse Y cells at size_y={size_y}"
        );
        assert_eq!(
            got.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            expected.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            "choice mismatch at size_y={size_y}"
        );

        first_leaf.skipped.store(0, Ordering::Relaxed);
        second_leaf.skipped.store(0, Ordering::Relaxed);
        lerp.sample_volume(&mut ctx, &mut got, volume).unwrap();
        lerp_ref
            .sample_volume(&mut ctx, &mut expected, volume)
            .unwrap();
        assert!(
            first_leaf.skipped.load(Ordering::Relaxed) > 0,
            "lerp first did not skip coarse Y cells at size_y={size_y}"
        );
        assert!(
            second_leaf.skipped.load(Ordering::Relaxed) > 0,
            "lerp second did not skip coarse Y cells at size_y={size_y}"
        );
        assert_eq!(
            got.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            expected.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            "lerp mismatch at size_y={size_y}"
        );
    }

    // Explicit 6-word-per-column demand mask at size_y = 384.
    let volume = DensityVolume::new([4, 384, 4], [0, -64, 0], [1; 3]).unwrap();
    let columns = volume.sizes()[0] * volume.sizes()[2];
    let words = mask_words(volume.sizes()[1]);
    assert_eq!(words, 6);
    let mut mask = vec![0u64; columns * words];
    let probed_ys = [3usize, 63, 64, 145, 255, 383];
    for col in (0..columns).step_by(3) {
        for &y in &probed_ys {
            mask[col * words + y / 64] |= 1u64 << (y % 64);
        }
    }
    let masked_leaf = Arc::new(CountingMultiWord {
        inner: noise(45),
        skipped: AtomicUsize::new(0),
    });
    let masked_interp = interp(masked_leaf.clone());
    let mut full = vec![0.0; volume.size()];
    masked_interp
        .sample_volume(&mut ctx, &mut full, volume)
        .unwrap();
    let mut partial = vec![-99.0; volume.size()];
    masked_interp
        .sample_needed(&mut ctx, &mut partial, volume, &mask)
        .unwrap();
    assert!(masked_leaf.skipped.load(Ordering::Relaxed) > 0);
    for col in (0..columns).step_by(3) {
        for &y in &probed_ys {
            let idx = col * 384 + y;
            assert_eq!(
                partial[idx].to_bits(),
                full[idx].to_bits(),
                "explicit 6-word mask mismatch at col={col} y={y}"
            );
        }
    }
}

#[test]
fn fused_overworld_shaped_dag_matches_sample_volume_and_cache_observers() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct CountingSampler {
        inner: Arc<dyn DensitySampler>,
        calls: AtomicUsize,
    }
    impl DensitySampler for CountingSampler {
        fn sample_value(&self, c: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.inner.sample_value(c, p)
        }
        fn sample_volume(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.inner.sample_volume(context, buffer, volume)
        }
    }

    let noise = |seed: i64, xz_scale: f64, y_scale: f64| -> Arc<dyn DensitySampler> {
        Arc::new(NoiseSampler {
            noise: Arc::new(PerlinNoise::new(&mut LegacyRandom::new(seed))),
            xz_scale,
            y_scale,
        })
    };
    let interp = |input: Arc<dyn DensitySampler>| -> Arc<dyn DensitySampler> {
        Arc::new(InterpolatedSampler::new(input, 4, 8).unwrap())
    };

    // Place structure influence over x <= 2, z <= 2 so [0..8, -64..320, 0..8] mixes active and culled columns.
    let beardifier: Arc<dyn DensitySampler> = Arc::new(Beardifier::new(
        vec![RigidPiece {
            bounds: StructureBounds::new([-14, 0, -14], [-10, 8, -10]).unwrap(),
            adjustment: TerrainAdjustment::BeardThin,
            ground_level_delta: 1,
        }],
        vec![JigsawJunction {
            source_x: -11,
            source_ground_y: 4,
            source_z: -11,
        }],
        StructureBounds::new([-20, -16, -20], [16, 32, 16]),
    ));
    let fields = WorldFields::default().with_field(WorldField::Beardifier, beardifier);
    let volume = DensityVolume::new([8, 384, 8], [0, -64, 0], [1; 3]).unwrap();
    let observer_points = [[0, -64, 0], [4, 0, 4], [8, 320, 8]];

    for (label, toggle) in [
        ("mixed_toggle", noise(52, 0.09, 0.11)),
        ("all_in_range_toggle", Arc::new(ConstantSampler(-1.0))),
    ] {
        let cache0_input = Arc::new(CountingSampler {
            inner: noise(51, 0.06, 0.08),
            calls: AtomicUsize::new(0),
        });
        let cache1_input = Arc::new(CountingSampler {
            inner: noise(53, 0.07, 0.09),
            calls: AtomicUsize::new(0),
        });
        let cache0: Arc<dyn DensitySampler> =
            Arc::new(CachingDensitySampler::new(0, cache0_input.clone()).unwrap());
        let cache1: Arc<dyn DensitySampler> =
            Arc::new(CachingDensitySampler::new(1, cache1_input.clone()).unwrap());

        let ridge_max: Arc<dyn DensitySampler> = Arc::new(BinarySampler {
            left: Arc::new(UnarySampler {
                input: interp(noise(54, 0.05, 0.07)),
                operation: UnaryOp::Abs,
            }),
            right: Arc::new(UnarySampler {
                input: interp(noise(55, 0.05, 0.07)),
                operation: UnaryOp::Abs,
            }),
            operation: BinaryOp::Maximum {
                right_max: f32::INFINITY,
            },
        });
        let outside_branch: Arc<dyn DensitySampler> = Arc::new(BinarySampler {
            left: interp(cache1.clone()),
            right: Arc::new(BinarySampler {
                left: Arc::new(ConstantSampler(1.5)),
                right: ridge_max,
                operation: BinaryOp::Multiply,
            }),
            operation: BinaryOp::Add,
        });
        let choice: Arc<dyn DensitySampler> = Arc::new(RangeChoiceSampler {
            input: interp(toggle),
            min_inclusive: -1e6,
            max_exclusive: 0.0,
            when_in_range: Arc::new(ConstantSampler(64.0)),
            when_out_of_range: outside_branch,
        });
        let combined: Arc<dyn DensitySampler> = Arc::new(BinarySampler {
            left: Arc::new(UnarySampler {
                input: interp(cache0.clone()),
                operation: UnaryOp::Squeeze,
            }),
            right: choice,
            operation: BinaryOp::Minimum {
                right_min: f32::NEG_INFINITY,
            },
        });
        let root: Arc<dyn DensitySampler> = Arc::new(BinarySampler {
            left: combined,
            right: Arc::new(ContextBoundSampler::new(WorldField::Beardifier)),
            operation: BinaryOp::Add,
        });

        let mut ref_ctx = SamplerContext::cached().with_world_fields(fields.clone());
        let mut fused_ctx = SamplerContext::cached().with_world_fields(fields.clone());
        let mut expected = vec![19.0; volume.size()];
        let mut actual = vec![-23.0; volume.size()];

        root.sample_volume(&mut ref_ctx, &mut expected, volume)
            .unwrap();
        let used = sample_volume_fused(&*root, &mut fused_ctx, &mut actual, volume).unwrap();
        assert!(used, "expected fused path for {label}");
        assert_eq!(
            actual.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            expected.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            "output mismatch for {label}"
        );
        assert_eq!(cache0_input.calls.load(Ordering::Relaxed), 2, "{label}");
        assert_eq!(cache1_input.calls.load(Ordering::Relaxed), 2, "{label}");

        for pos in observer_points {
            assert_eq!(
                cache0.sample_value(&mut fused_ctx, pos).unwrap().to_bits(),
                cache0.sample_value(&mut ref_ctx, pos).unwrap().to_bits(),
                "cache0 observer mismatch for {label} at {pos:?}"
            );
            assert_eq!(
                cache1.sample_value(&mut fused_ctx, pos).unwrap().to_bits(),
                cache1.sample_value(&mut ref_ctx, pos).unwrap().to_bits(),
                "cache1 observer mismatch for {label} at {pos:?}"
            );
        }
        assert_eq!(cache0_input.calls.load(Ordering::Relaxed), 2, "{label}");
        assert_eq!(cache1_input.calls.load(Ordering::Relaxed), 2, "{label}");
    }
}
