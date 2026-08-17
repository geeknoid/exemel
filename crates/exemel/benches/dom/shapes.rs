prepared_benchmark!(
    READONLY_BYTES_SHAPES,
    register_readonly_bytes_shapes,
    DOM_GROUP,
    "readonly_bytes_shapes",
    gungraun_config = benchmarks::heap_config(),
    [
        wide_compact(shape_inputs::ShapeInputs::new(Shape::Wide, false)),
        wide_indented(shape_inputs::ShapeInputs::new(Shape::Wide, true)),
        deep_compact(shape_inputs::ShapeInputs::new(Shape::Deep, false)),
        deep_indented(shape_inputs::ShapeInputs::new(Shape::Deep, true)),
        text_compact(shape_inputs::ShapeInputs::new(Shape::Text, false)),
        text_indented(shape_inputs::ShapeInputs::new(Shape::Text, true)),
        namespaces_compact(shape_inputs::ShapeInputs::new(Shape::Namespaces, false)),
        namespaces_indented(shape_inputs::ShapeInputs::new(Shape::Namespaces, true)),
    ],
    fn readonly_bytes_shapes(input: &shape_inputs::ShapeInputs) -> Vec<u8> {
        black_box(input).readonly_bytes()
    }
);

prepared_benchmark!(
    READONLY_STRING_SHAPES,
    register_readonly_string_shapes,
    DOM_GROUP,
    "readonly_string_shapes",
    gungraun_config = benchmarks::heap_config(),
    [
        wide_compact(shape_inputs::ShapeInputs::new(Shape::Wide, false)),
        wide_indented(shape_inputs::ShapeInputs::new(Shape::Wide, true)),
        deep_compact(shape_inputs::ShapeInputs::new(Shape::Deep, false)),
        deep_indented(shape_inputs::ShapeInputs::new(Shape::Deep, true)),
        text_compact(shape_inputs::ShapeInputs::new(Shape::Text, false)),
        text_indented(shape_inputs::ShapeInputs::new(Shape::Text, true)),
        namespaces_compact(shape_inputs::ShapeInputs::new(Shape::Namespaces, false)),
        namespaces_indented(shape_inputs::ShapeInputs::new(Shape::Namespaces, true)),
    ],
    fn readonly_string_shapes(input: &shape_inputs::ShapeInputs) -> String {
        black_box(input).readonly_string()
    }
);

macro_rules! generic_shape_walk {
    ($constant:ident, $register:ident, $function:ident, $method:ident, $name:literal) => {
        prepared_benchmark!(
            $constant,
            $register,
            DOM_GROUP,
            $name,
            gungraun_config = benchmarks::heap_config(),
            [
                wide(shape_inputs::ShapeInputs::new(Shape::Wide, false)),
                deep(shape_inputs::ShapeInputs::new(Shape::Deep, false)),
                text(shape_inputs::ShapeInputs::new(Shape::Text, false)),
                namespaces(shape_inputs::ShapeInputs::new(Shape::Namespaces, false)),
            ],
            fn $function(input: &shape_inputs::ShapeInputs) -> (usize, usize) {
                black_box(input).$method()
            }
        );
    };
}

generic_shape_walk!(
    MUTABLE_GENERIC_SHAPES,
    register_mutable_generic_shapes,
    mutable_generic_shapes,
    mutable_walk,
    "mutable_generic_shapes"
);
generic_shape_walk!(
    READONLY_GENERIC_SHAPES,
    register_readonly_generic_shapes,
    readonly_generic_shapes,
    readonly_walk,
    "readonly_generic_shapes"
);

macro_rules! shape_axis_benchmark {
    ($constant:ident, $register:ident, $method:ident, $name:literal, $result:ty) => {
        prepared_benchmark!(
            $constant,
            $register,
            DOM_GROUP,
            $name,
            gungraun_config = benchmarks::heap_config(),
            [
                wide_early(shape_inputs::AxisInputs::new(Shape::Wide, 0)),
                wide_middle(shape_inputs::AxisInputs::new(Shape::Wide, 1)),
                wide_late(shape_inputs::AxisInputs::new(Shape::Wide, 2)),
                deep_early(shape_inputs::AxisInputs::new(Shape::Deep, 0)),
                deep_middle(shape_inputs::AxisInputs::new(Shape::Deep, 1)),
                deep_late(shape_inputs::AxisInputs::new(Shape::Deep, 2)),
            ],
            fn $method(input: &shape_inputs::AxisInputs) -> $result {
                black_box(input).$method()
            }
        );
    };
}

shape_axis_benchmark!(
    FOLLOWING_FIRST_SHAPES,
    register_following_first_shapes,
    following_first,
    "following_first_shapes_16k",
    Option<NodeHandle>
);
shape_axis_benchmark!(
    FOLLOWING_COUNT_SHAPES,
    register_following_count_shapes,
    following_count,
    "following_count_shapes_16k",
    usize
);
shape_axis_benchmark!(
    PRECEDING_COUNT_SHAPES,
    register_preceding_count_shapes,
    preceding_count,
    "preceding_count_shapes_16k",
    usize
);
