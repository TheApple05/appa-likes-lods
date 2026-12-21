pub fn reduce(cols:&[Column],width:usize)->(Vec<Span>,Vec<usize>){
    let mut offsets=Vec::new();
    let mut out=Vec::new();
    let mut coverage=Vec::new();
    let mut events=Vec::new();
    let mut sorted=Vec::new();
    let mut votes=Vec::new();
    let mut rooted=Vec::new();
    for z in (0..16).step_by(width){
        for x in (0..16).step_by(width){
            reduce_spans_into(|u,v|cols[u+v*16].spans.as_slice(),x,z,width,
                &mut events,&mut sorted,&mut votes,&mut rooted,&mut coverage,&mut out);
            offsets.push(out.len());
        }
    }
    (out,offsets)
}
