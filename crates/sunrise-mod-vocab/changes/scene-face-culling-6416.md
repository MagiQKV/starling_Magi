# Scene face culling at the `i32` edge

`DrawContext::draw_scene` treats a block neighbour outside the `i32` coordinate range as absent when culling faces, instead of overflowing or wrapping to the opposite edge.
