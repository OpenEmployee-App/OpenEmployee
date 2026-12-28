knowledge_terms(
    setweight(to_tsvector('simple',$6),'A') ||
    setweight(to_tsvector('simple',locator),'B') ||
    to_tsvector('simple',body),$6,locator,body
)
