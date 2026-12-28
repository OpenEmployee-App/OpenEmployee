SELECT v.citation_id{projection} FROM {} v WHERE EXISTS(
        SELECT 1 FROM readable_passages p WHERE p.principal_id=$1 AND p.collection_id=$2 AND p.citation_id=v.citation_id)
        ORDER BY (v.embedding <=> (SELECT $3::text::vector)){ordering} LIMIT 50
