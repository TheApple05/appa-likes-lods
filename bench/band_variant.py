"""Measure proposed checked band readers without changing the game first."""
def trial(s,name):
    def change(a,b):
        nonlocal s
        if s.count(a)!=1:raise ValueError((a,s.count(a)))
        s=s.replace(a,b)
    if 'word' in name:
        change('''    let mut mask = [0u64; BAND_ROWS / 8];
    for (i, row) in heights.as_chunks::<WIDTH>().0.iter().enumerate() {
        mask[i / 8] |= u64::from(row[column]) << ((i % 8) * 8);
    }''','''    if column >= WIDTH {
        return None;
    }
    let mut mask = [0u64; BAND_ROWS / 8];
    let rows = heights.as_chunks::<WIDTH>().0;
    let (words, tail) = rows.as_chunks::<8>();
    for (target, word) in mask.iter_mut().zip(words) {
        *target = u64::from_le_bytes(std::array::from_fn(|i| word[i][column]));
    }
    if !tail.is_empty() {
        mask[words.len()] = tail.iter().rev().fold(0, |word, row| {
            (word << 8) | u64::from(row[column])
        });
    }''')
    if 'single' in name:
        change('''    let (symbols, rest) = indices.split_at_checked(count)?;
    *indices = rest;
    let mut symbols = symbols.iter();''','''    let (mut symbols, rest) = indices.split_at_checked(count)?;
    *indices = rest;''')
        change('''            let index = *symbols.next()?;''','''            let (&index, next) = symbols.split_first()?;
            symbols = next;''')
    if 'vec' in name:
        change('let mut spans = Spans::with_capacity(count);','let mut spans = Vec::with_capacity(count);')
        change('(!gap).then_some(spans)','(!gap).then(|| spans.into())')
    return s
